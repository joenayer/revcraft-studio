#![forbid(unsafe_code)]
//! Integrated interactive 3D BIM Studio Web/Desktop UI (`revcraft-studio-ui`)
//! wiring `revcraft-rvt-writer` (Phases 1–15) and `revcraft-cloud-workshare` (Phases 1–9)
//! inside a single clean-room, zero-CDN Rust HTTP/WebSocket application.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use revcraft_cloud_workshare::auth::{AuthConfig, AuthenticatedPrincipal};
use revcraft_cloud_workshare::blob_store::{SnapshotBlobStore, sha256_hex};
use revcraft_cloud_workshare::phase4::{
    CoordinationIssue, CreateIssueInput, IssueKind, IssuePriority, IssueStatus, IssueViewpoint, TransitionIssueInput,
};
use revcraft_cloud_workshare::phase5::{ArtifactKind, AttachArtifactInput};
use revcraft_cloud_workshare::phase9::HeartbeatPresenceInput;
use revcraft_cloud_workshare::server::{WorkshareServerState, build_router as build_workshare_router};
use revcraft_cloud_workshare::sqlite_store::{SqliteWorkshareStore, SyncDeltaInput};
use revcraft_cloud_workshare::{DeltaOp, Role, WorkshareError};
use revcraft_rvt_writer::phase7::{
    ElementPhaseSpec, GridCurve, GridSpec, PhaseSpec, SheetSpec, ViewDiscipline, ViewKind, ViewSpec, ViewportPlacementSpec,
};
use revcraft_rvt_writer::phase8::Transform3D;
use revcraft_rvt_writer::phase14::{CostRateSpec, QtoUnit, ScheduleTask4DSpec};
use revcraft_rvt_writer::phase15::{
    CoordinationViewSpec, FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, PointCloudFormat, PointCloudSample,
    PointCloudScanSpec,
};
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, LevelSpec, RvtWriter};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

mod phase10;
mod phase11;
mod phase12;
mod phase13;
mod phase14;
mod phase15;
mod phase16;
mod phase17;
mod phase18;
mod phase19;
mod phase20;
mod phase21;
mod phase22;
mod phase23;
mod phase24;
mod phase25;
mod phase26;
mod phase27;
mod phase28;
mod phase29;
mod phase30;
mod phase31;
mod phase32;
mod phase33;
mod phase34;
mod phase35;
mod phase36;
mod phase37;
mod phase38;
mod phase39;
mod phase40;
mod phase41;
mod phase42;
mod phase5;
mod phase6;
mod phase7;
mod phase8;
mod phase9;

pub use phase5::*;
pub use phase6::*;
pub use phase7::*;
pub use phase8::*;
pub use phase9::{StudioConstraintSolveResponse, StudioSheetMeta};

const FT_PER_M: f64 = 1.0 / 0.3048;
const M_PER_FT: f64 = 0.3048;
pub const MAX_STUDIO_BODY_BYTES: usize = 512 * 1024;
pub const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMPORT_SKIPPED_NOTES: usize = 25;
pub(crate) const MAX_STUDIO_ELEMENTS: usize = 10_000;
const MAX_COORD_M: f64 = 10_000.0;
pub(crate) const MIN_DIM_M: f64 = 0.01;
pub(crate) const MAX_DIM_M: f64 = 500.0;
const MAX_UNDO_HISTORY: usize = 128;
const WS_TICKET_TTL_S: u64 = 30;
const MAX_WS_TICKETS: usize = 1024;
const MAX_WS_TICKETS_PER_USER: usize = 16;
const MAX_ACTIVE_CURSORS: usize = 256;
const MAX_PRESENCE_LABEL_LEN: usize = 128;
const MAX_BCF_TITLE_LEN: usize = 160;
const MAX_BCF_DESC_LEN: usize = 2_000;
const MAX_BCF_NOTE_LEN: usize = 512;
const MAX_BCF_ELEMENT_IDS: usize = 32;
const STUDIO_EVENT_BUS_CAPACITY: usize = 256;

const STUDIO_APP_HTML: &str = include_str!("studio_app.html");
const STUDIO_APP_JS: &str = include_str!("studio_app.js");
const STUDIO_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; frame-ancestors 'none'";

pub const DEFAULT_STUDIO_PROJECT_ID: &str = "studio-showcase";
pub const DEFAULT_VIEW_ID: u32 = 6001;
pub const DEFAULT_SHEET_ID: u32 = 7001;
pub const DEFAULT_SCAN_ID: u32 = 15001;
pub const DEFAULT_PHASE_ID: u32 = 5002;
pub const DEFAULT_COORD_VIEW_ID: u32 = 15021;

pub(crate) fn unix_now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub(crate) fn m_to_ft(m: f64) -> f64 {
    m * FT_PER_M
}

pub(crate) fn ft_to_m(ft: f64) -> f64 {
    ft * M_PER_FT
}

pub(crate) fn is_3d_model_category(cat: CategoryId) -> bool {
    !matches!(
        cat,
        CategoryId::Level
            | CategoryId::Grid
            | CategoryId::Phase
            | CategoryId::View
            | CategoryId::Sheet
            | CategoryId::Viewport
            | CategoryId::DuctSystem
            | CategoryId::PipingSystem
            | CategoryId::ElectricalCircuit
            | CategoryId::Material
            | CategoryId::Schedule
            | CategoryId::Dimension
            | CategoryId::WallTag
            | CategoryId::DoorTag
            | CategoryId::WindowTag
            | CategoryId::RoomTag
            | CategoryId::FurnitureTag
            | CategoryId::GenericModelTag
            | CategoryId::DuctTag
            | CategoryId::PipeTag
            | CategoryId::SketchLines
    )
}

fn category_color_hex(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall | CategoryId::CurtainPanel => "#cbd5e1",
        CategoryId::Floor | CategoryId::Ceiling | CategoryId::Roof => "#64748b",
        CategoryId::Door => "#f59e0b",
        CategoryId::Window => "#38bdf8",
        CategoryId::Column | CategoryId::Beam | CategoryId::Rebar => "#818cf8",
        CategoryId::Pipe | CategoryId::FabricationPipework => "#10b981",
        CategoryId::Duct | CategoryId::FabricationDuctwork => "#22d3ee",
        CategoryId::CableTray => "#a78bfa",
        _ => "#94a3b8",
    }
}

fn user_color_hex(user: &str) -> &'static str {
    const PALETTE: [&str; 8] = ["#38bdf8", "#f59e0b", "#10b981", "#f472b6", "#a78bfa", "#fb7185", "#2dd4bf", "#facc15"];
    let mut h: u32 = 2166136261;
    for b in user.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(16777619);
    }
    PALETTE[(h as usize) % PALETTE.len()]
}

/// Interactive 3D section box (6 axis-aligned clipping planes in meters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioSectionBox {
    pub enabled: bool,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
}

impl Default for StudioSectionBox {
    fn default() -> Self {
        Self { enabled: false, min_m: [-1.0, -1.0, -1.0], max_m: [12.0, 10.0, 5.0] }
    }
}

impl StudioSectionBox {
    pub fn validate(&self) -> Result<(), (StatusCode, String)> {
        for (i, axis) in ["x", "y", "z"].iter().enumerate() {
            validate_coord(&format!("min_m.{axis}"), self.min_m[i])?;
            validate_coord(&format!("max_m.{axis}"), self.max_m[i])?;
            if self.min_m[i] >= self.max_m[i] {
                return Err((StatusCode::BAD_REQUEST, format!("section box min_m.{axis} must be strictly less than max_m.{axis}")));
            }
        }
        Ok(())
    }

    /// Intersects an element AABB `[min_m, max_m]` with the active section box.
    /// Returns `None` if culled completely outside the section box or if any coordinate is non-finite.
    pub fn clip_aabb(&self, min_m: [f64; 3], max_m: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
        if !min_m.iter().all(|v| v.is_finite())
            || !max_m.iter().all(|v| v.is_finite())
            || !self.min_m.iter().all(|v| v.is_finite())
            || !self.max_m.iter().all(|v| v.is_finite())
        {
            return None;
        }
        if !self.enabled {
            return Some((min_m, max_m));
        }
        let cmin = [min_m[0].max(self.min_m[0]), min_m[1].max(self.min_m[1]), min_m[2].max(self.min_m[2])];
        let cmax = [max_m[0].min(self.max_m[0]), max_m[1].min(self.max_m[1]), max_m[2].min(self.max_m[2])];
        if cmin[0] >= cmax[0] || cmin[1] >= cmax[1] || cmin[2] >= cmax[2] { None } else { Some((cmin, cmax)) }
    }

    /// Returns true if a 3D point lies inside the active section box (or if disabled).
    pub fn contains_point(&self, p: [f64; 3]) -> bool {
        if !self.enabled {
            return true;
        }
        p[0] >= self.min_m[0]
            && p[0] <= self.max_m[0]
            && p[1] >= self.min_m[1]
            && p[1] <= self.max_m[1]
            && p[2] >= self.min_m[2]
            && p[2] <= self.max_m[2]
    }
}

#[derive(Debug, Clone)]
pub(crate) enum StudioCommand {
    Created {
        element: ElementSpec,
        phase: Option<ElementPhaseSpec>,
        meta: Option<StudioElementMetadata>,
    },
    Updated {
        before: ElementSpec,
        after: ElementSpec,
        before_yaw: Option<f64>,
        after_yaw: Option<f64>,
    },
    BatchUpdated {
        changes: Vec<(ElementSpec, ElementSpec)>,
    },
    Deleted {
        element: ElementSpec,
        phase: Option<ElementPhaseSpec>,
        meta: Option<StudioElementMetadata>,
    },
    Imported {
        replaced_elements: Vec<ElementSpec>,
        replaced_phases: Vec<ElementPhaseSpec>,
        added_elements: Vec<ElementSpec>,
        added_phases: Vec<ElementPhaseSpec>,
    },
    LevelCreated {
        level: LevelSpec,
    },
    LevelUpdated {
        before_level: LevelSpec,
        after_level: LevelSpec,
        element_changes: Vec<(ElementSpec, ElementSpec)>,
        meta_level_name_changes: Vec<(u32, CategoryId, String, String)>,
    },
    GridCreated {
        grid: GridSpec,
    },
    RoomsDetected {
        added_elements: Vec<ElementSpec>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
        added_room_geom: Vec<(u32, phase5::StudioRoomGeometry)>,
        added_tags: Vec<revcraft_rvt_writer::AnnotationTagSpec>,
    },
    WallJoinsTrimmed {
        before: Vec<(u32, FeetBox)>,
        after: Vec<(u32, FeetBox)>,
    },
    CurtainWallCreated {
        record: phase5::StudioCurtainWallRecord,
        added_elements: Vec<ElementSpec>,
        added_symbol_names: Vec<revcraft_rvt_writer::SymbolNameSpec>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    StairCreated {
        record: phase5::StudioStairRecord,
        added_elements: Vec<ElementSpec>,
        added_symbol_names: Vec<revcraft_rvt_writer::SymbolNameSpec>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    FramingBayCreated {
        record: phase5::StudioFramingBayRecord,
        added_elements: Vec<ElementSpec>,
        added_symbol_names: Vec<revcraft_rvt_writer::SymbolNameSpec>,
        added_level_refs: Vec<(u32, u32)>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    RoofCreated {
        record: phase5::StudioRoofRecord,
        added_elements: Vec<ElementSpec>,
        added_sketch_lines: Vec<revcraft_rvt_writer::SketchLineSpec>,
        added_class_tag_overrides: Vec<(u32, u16)>,
        added_level_refs: Vec<(u32, u32)>,
        added_type_refs: Vec<(u32, u32)>,
        added_roof_predefined_type: (u32, String),
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    MepRunCreated {
        record: phase5::StudioMepRunRecord,
        added_elements: Vec<ElementSpec>,
        added_level_refs: Vec<(u32, u32)>,
        added_ducts: Vec<revcraft_rvt_writer::DuctSpec>,
        added_pipes: Vec<revcraft_rvt_writer::PipeSpec>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    SheetCreated {
        record: phase5::StudioSheetRecord,
        added_elements: Vec<ElementSpec>,
        added_symbols: Vec<revcraft_rvt_writer::SymbolNameSpec>,
        added_views: Vec<revcraft_rvt_writer::ViewSpec>,
        added_sheets: Vec<revcraft_rvt_writer::SheetSpec>,
        added_phases: Vec<ElementPhaseSpec>,
        added_meta: Vec<(u32, StudioElementMetadata)>,
    },
    RebarCageCreated {
        record: phase5::StudioRebarCageRecord,
        added_bar_types: Vec<revcraft_rvt_writer::RebarBarTypeSpec>,
        added_rebars: Vec<revcraft_rvt_writer::RebarSpec>,
        added_phases: Vec<ElementPhaseSpec>,
    },
    ToposurfaceCreated {
        record: phase5::StudioToposurfaceRecord,
        spec: revcraft_rvt_writer::ToposurfaceSpec,
        added_phase: ElementPhaseSpec,
    },
    BuildingPadCreated {
        record: phase5::StudioBuildingPadRecord,
        spec: revcraft_rvt_writer::BuildingPadSpec,
        added_phase: ElementPhaseSpec,
    },
    ScheduleTask4DCreated {
        record: phase5::StudioScheduleTask4DRecord,
        spec: revcraft_rvt_writer::ScheduleTask4DSpec,
    },
    CostRateCreated {
        record: phase5::StudioCostRateRecord,
        spec: revcraft_rvt_writer::CostRateSpec,
    },
    EnergySpaceCreated {
        record: phase5::StudioEnergySpaceRecord,
        spec: revcraft_rvt_writer::EnergySpaceSpec,
    },
    HvacZoneCreated {
        record: phase5::StudioHvacZoneRecord,
        spec: revcraft_rvt_writer::HvacZoneSpec,
    },
    PointCloudCreated {
        record: phase5::StudioPointCloudRecord,
        spec: revcraft_rvt_writer::PointCloudScanSpec,
    },
    FabricationSpoolCreated {
        record: phase5::StudioFabricationSpoolRecord,
        spec: revcraft_rvt_writer::FabricationSpoolSpec,
    },
    CoordinationViewCreated {
        record: phase5::StudioCoordinationViewRecord,
        spec: revcraft_rvt_writer::CoordinationViewSpec,
    },
    DesignOptionCreated {
        set_record: Option<phase5::StudioDesignOptionSetRecord>,
        set_spec: Option<revcraft_rvt_writer::DesignOptionSetSpec>,
        option_record: phase5::StudioDesignOptionRecord,
        option_spec: revcraft_rvt_writer::DesignOptionSpec,
        assignments: Vec<revcraft_rvt_writer::ElementDesignOptionSpec>,
    },
    RevisionCreated {
        record: phase5::StudioRevisionRecord,
        spec: revcraft_rvt_writer::RevisionSpec,
        clouds: Vec<revcraft_rvt_writer::RevisionCloudSpec>,
    },
    BulkParameterEdited {
        items: Vec<phase24::BulkParamUndoItem>,
    },
    AreaCreated {
        scheme_spec: Option<revcraft_rvt_writer::AreaSchemeSpec>,
        area_spec: revcraft_rvt_writer::AreaSpec,
    },
    AssemblyCreated {
        spec: revcraft_rvt_writer::AssemblySpec,
        worksets: Vec<&'static str>,
    },
    WallLayoutCreated {
        elements: Vec<ElementSpec>,
        metas: Vec<(u32, StudioElementMetadata)>,
        worksets: Vec<&'static str>,
    },
    KeynoteCreated {
        entry_spec: Option<revcraft_rvt_writer::KeynoteEntrySpec>,
        tag_spec: revcraft_rvt_writer::KeynoteTagSpec,
        worksets: Vec<&'static str>,
    },
    SteelConnectionCreated {
        spec: revcraft_rvt_writer::StructuralConnectionSpec,
    },
    CustomScheduleCreated {
        spec: revcraft_rvt_writer::ScheduleSpec,
    },
    ViewTemplateCreated {
        spec: revcraft_rvt_writer::ViewTemplateSpec,
    },
    CoordinatesUpdated {
        before: Option<revcraft_rvt_writer::ProjectCoordinatesSpec>,
        after: revcraft_rvt_writer::ProjectCoordinatesSpec,
    },
    RvtLinkCreated {
        spec: revcraft_rvt_writer::RvtLinkSpec,
    },
    ViewFilterCreated {
        spec: revcraft_rvt_writer::ViewFilterSpec,
        attached_template_id: Option<u32>,
    },
    ColorFillSchemeCreated {
        spec: revcraft_rvt_writer::ColorFillSchemeSpec,
    },
    ModelGroupCreated {
        group_type: Option<revcraft_rvt_writer::ModelGroupTypeSpec>,
        instances: Vec<revcraft_rvt_writer::ModelGroupInstanceSpec>,
    },
    FilledRegionCreated {
        spec: revcraft_rvt_writer::FilledRegionSpec,
    },
    DetailLineCreated {
        spec: revcraft_rvt_writer::DetailLineSpec,
    },
    AnalyticalNodeCreated {
        spec: revcraft_rvt_writer::AnalyticalNodeSpec,
    },
    AnalyticalMemberCreated {
        spec: revcraft_rvt_writer::AnalyticalMemberSpec,
    },
    LoadCaseCreated {
        spec: revcraft_rvt_writer::LoadCaseSpec,
    },
    StructuralLoadCreated {
        spec: revcraft_rvt_writer::StructuralLoadSpec,
    },
    ElectricalCircuitCreated {
        spec: revcraft_rvt_writer::ElectricalCircuitLoadSpec,
    },
    FamilyFormulaCreated {
        spec: revcraft_rvt_writer::FamilyFormulaSpec,
    },
    FamilyConstraintCreated {
        spec: revcraft_rvt_writer::FamilyConstraintSpec,
    },
    DetailComponentCreated {
        spec: revcraft_rvt_writer::DetailComponentSpec,
    },
    TitleBlockCreated {
        spec: revcraft_rvt_writer::TitleBlockSpec,
    },
    ScopeBoxCreated {
        spec: phase30::ScopeBoxSpec,
    },
    SharedParameterDefCreated {
        def: phase30::SharedParameterDef,
    },
    SharedParameterValueSet {
        parameter_id: u32,
        element_id: u32,
        previous: Option<String>,
        new_value: String,
    },
    ProjectInfoUpdated {
        before: phase30::ProjectInfoSpec,
        after: phase30::ProjectInfoSpec,
    },
    LinkedModelCreated {
        spec: phase30::LinkedModelSpec,
    },
    PhaseFilterCreated {
        spec: phase31::PhaseFilterSpec,
    },
    ElementPhaseAssigned {
        element_id: u32,
        workset: &'static str,
        before: Option<phase31::ElementPhaseAssignment>,
        after: phase31::ElementPhaseAssignment,
    },
    FillPatternCreated {
        spec: phase31::FillPatternSpec,
    },
    MaterialCreated {
        spec: phase31::MaterialSpec,
    },
    ElementMaterialAssigned {
        element_id: u32,
        workset: &'static str,
        previous: Option<u32>,
        new_material_id: u32,
    },
    ModelWarningStatusSet {
        warning_key: String,
        workset: &'static str,
        before: Option<phase31::WarningResolutionSpec>,
        after: phase31::WarningResolutionSpec,
    },
}

impl StudioCommand {
    fn touched_worksets(&self) -> BTreeSet<&'static str> {
        let mut out = BTreeSet::new();
        match self {
            Self::Created { element, .. } | Self::Deleted { element, .. } => {
                out.insert(workset_for_category(element.category));
            }
            Self::Updated { after, .. } => {
                out.insert(workset_for_category(after.category));
            }
            Self::BatchUpdated { changes } => {
                for (_, after) in changes {
                    out.insert(workset_for_category(after.category));
                }
            }
            Self::Imported { replaced_elements, added_elements, .. } => {
                for e in replaced_elements.iter().chain(added_elements.iter()) {
                    out.insert(workset_for_category(e.category));
                }
            }
            Self::LevelCreated { .. } => {
                out.insert("Architecture");
            }
            Self::LevelUpdated { element_changes, meta_level_name_changes, .. } => {
                out.insert("Architecture");
                for (_, after) in element_changes {
                    out.insert(workset_for_category(after.category));
                }
                for (_, el_cat, _, _) in meta_level_name_changes {
                    out.insert(workset_for_category(*el_cat));
                }
            }
            Self::GridCreated { .. } => {
                out.insert("Structure");
            }
            Self::RoomsDetected { .. } => {
                out.insert("Architecture");
            }
            Self::WallJoinsTrimmed { .. } => {
                out.insert("Architecture");
            }
            Self::CurtainWallCreated { .. } => {
                out.insert("Architecture");
            }
            Self::StairCreated { .. } => {
                out.insert("Architecture");
            }
            Self::FramingBayCreated { record, .. } => {
                out.insert("Structure");
                if !record.slab_ids.is_empty() {
                    out.insert("Architecture");
                }
            }
            Self::RoofCreated { .. } => {
                out.insert("Architecture");
            }
            Self::MepRunCreated { .. } | Self::EnergySpaceCreated { .. } | Self::HvacZoneCreated { .. } => {
                out.insert("MEP");
            }
            Self::PointCloudCreated { .. }
            | Self::CoordinationViewCreated { .. }
            | Self::DesignOptionCreated { .. }
            | Self::RevisionCreated { .. }
            | Self::AreaCreated { .. } => {
                out.insert("Architecture");
            }
            Self::AssemblyCreated { worksets, .. } | Self::WallLayoutCreated { worksets, .. } | Self::KeynoteCreated { worksets, .. } => {
                for &ws in worksets {
                    out.insert(ws);
                }
            }
            Self::SteelConnectionCreated { .. }
            | Self::AnalyticalNodeCreated { .. }
            | Self::AnalyticalMemberCreated { .. }
            | Self::LoadCaseCreated { .. }
            | Self::StructuralLoadCreated { .. } => {
                out.insert("Structure");
            }
            Self::ElectricalCircuitCreated { .. } => {
                out.insert("MEP");
            }
            Self::CustomScheduleCreated { .. }
            | Self::ViewTemplateCreated { .. }
            | Self::CoordinatesUpdated { .. }
            | Self::RvtLinkCreated { .. }
            | Self::ViewFilterCreated { .. }
            | Self::ColorFillSchemeCreated { .. }
            | Self::ModelGroupCreated { .. }
            | Self::FilledRegionCreated { .. }
            | Self::DetailLineCreated { .. }
            | Self::FamilyFormulaCreated { .. }
            | Self::FamilyConstraintCreated { .. }
            | Self::DetailComponentCreated { .. }
            | Self::TitleBlockCreated { .. }
            | Self::ScopeBoxCreated { .. }
            | Self::SharedParameterDefCreated { .. }
            | Self::SharedParameterValueSet { .. }
            | Self::ProjectInfoUpdated { .. }
            | Self::LinkedModelCreated { .. }
            | Self::PhaseFilterCreated { .. }
            | Self::FillPatternCreated { .. }
            | Self::MaterialCreated { .. } => {
                out.insert("Architecture");
            }
            Self::ElementPhaseAssigned { workset, .. }
            | Self::ElementMaterialAssigned { workset, .. }
            | Self::ModelWarningStatusSet { workset, .. } => {
                out.insert(workset);
            }
            Self::BulkParameterEdited { items } => {
                for item in items {
                    out.insert(item.workset);
                }
            }
            Self::FabricationSpoolCreated { spec, .. } => {
                out.insert(phase23::workset_for_fabrication_discipline(spec.discipline));
            }
            Self::SheetCreated { record, .. } => {
                let ws: &'static str = match record.workset.as_str() {
                    "Architecture" => "Architecture",
                    "Structure" => "Structure",
                    "MEP" => "MEP",
                    _ => "Shared",
                };
                out.insert(ws);
            }
            Self::RebarCageCreated { .. } => {
                out.insert("Structure");
            }
            Self::ToposurfaceCreated { .. }
            | Self::BuildingPadCreated { .. }
            | Self::ScheduleTask4DCreated { .. }
            | Self::CostRateCreated { .. } => {
                out.insert("Architecture");
            }
        }
        out
    }
}

pub(crate) fn workset_for_category(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation | CategoryId::Rebar => {
            "Structure"
        }
        CategoryId::Pipe | CategoryId::Duct | CategoryId::CableTray | CategoryId::FabricationPipework | CategoryId::FabricationDuctwork => {
            "MEP"
        }
        _ => "Architecture",
    }
}

pub(crate) fn ensure_workset_not_locked_by_other(state: &StudioState, actor: &str, workset: &str) -> Result<(), (StatusCode, String)> {
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("cloud project load failed: {e}")))?;
    let now = unix_now_s();
    if let Some(ws) = project.worksets.get(workset)
        && let Some(lease) = ws.lease.as_ref()
        && lease.expires_at_s > now
        && lease.owner != actor
    {
        return Err((StatusCode::CONFLICT, format!("workset '{workset}' is locked by '{}'", lease.owner)));
    }
    Ok(())
}

fn validate_presence_label(field: &str, raw: Option<String>) -> Result<Option<String>, (StatusCode, String)> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
            }
            if trimmed.len() > MAX_PRESENCE_LABEL_LEN {
                return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds {MAX_PRESENCE_LABEL_LEN} bytes")));
            }
            if trimmed.chars().any(|c| c.is_control()) {
                return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct StudioHistory {
    undo_stack: VecDeque<StudioCommand>,
    redo_stack: VecDeque<StudioCommand>,
}

impl StudioHistory {
    pub(crate) fn push_undo(&mut self, cmd: StudioCommand) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(cmd);
        self.redo_stack.clear();
    }
}

#[derive(Debug, Clone)]
struct CursorOverlay {
    selected_element_id: Option<u32>,
    cursor_m: Option<[f64; 3]>,
    expires_at_s: u64,
}

#[derive(Debug, Clone)]
struct WsTicketEntry {
    user: String,
    expires_at_s: u64,
}

/// Real-time WebSocket event broadcast to connected Studio clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioWsEvent {
    pub event_type: String,
    pub actor: String,
    pub element_id: Option<u32>,
    pub timestamp_s: u64,
    pub detail: Option<String>,
}

/// Shared application state uniting live `RvtWriter` authoring and `WorkshareServerState` cloud collaboration.
#[derive(Clone)]
pub struct StudioState {
    pub project_id: String,
    pub writer: Arc<RwLock<RvtWriter>>,
    pub workshare: WorkshareServerState,
    pub(crate) history: Arc<RwLock<StudioHistory>>,
    pub(crate) catalog: Arc<RwLock<StudioCatalog>>,
    section_box: Arc<RwLock<StudioSectionBox>>,
    cursors: Arc<RwLock<BTreeMap<String, CursorOverlay>>>,
    ws_tickets: Arc<RwLock<BTreeMap<String, WsTicketEntry>>>,
    studio_events: broadcast::Sender<StudioWsEvent>,
}

impl StudioState {
    /// Creates a live dual-engine Studio state backed by SQLite WAL + SHA-256 blob store
    /// and pre-seeded with a multi-discipline Phases 1–15 showcase building.
    pub fn new_showcase(
        project_id: impl Into<String>,
        admin_user: impl Into<String>,
        store: SqliteWorkshareStore,
        auth: AuthConfig,
        blobs: SnapshotBlobStore,
    ) -> Result<Self, WorkshareError> {
        let project_id = project_id.into();
        let admin_user = admin_user.into();
        let now = unix_now_s();
        let mut writer = build_showcase_writer();
        let catalog = seed_default_catalog(&mut writer);

        if store.load_project(&project_id).is_err() {
            store.create_project(&project_id, "RevCraft Studio Showcase", &admin_user, &["Architecture", "Structure", "MEP"], now)?;
            let _ = store.create_issue(
                &project_id,
                &admin_user,
                CreateIssueInput {
                    title: "Overhead Chilled Water Pipe vs Main Beam Clearance".to_string(),
                    description: "Pipe #2012 intersects Structural Beam #2010 at z=2.75m; route below 2.40m.".to_string(),
                    kind: IssueKind::Clash,
                    priority: IssuePriority::High,
                    assignee: Some(admin_user.clone()),
                    due_date: None,
                    viewpoint: None,
                    element_ids: vec!["el-2010".to_string(), "el-2012".to_string()],
                },
                now,
            );
        }

        let workshare = WorkshareServerState::with_blob_store(store, auth, blobs);
        let (studio_events, _) = broadcast::channel(STUDIO_EVENT_BUS_CAPACITY);
        Ok(Self {
            project_id,
            writer: Arc::new(RwLock::new(writer)),
            workshare,
            history: Arc::new(RwLock::new(StudioHistory::default())),
            catalog: Arc::new(RwLock::new(catalog)),
            section_box: Arc::new(RwLock::new(StudioSectionBox::default())),
            cursors: Arc::new(RwLock::new(BTreeMap::new())),
            ws_tickets: Arc::new(RwLock::new(BTreeMap::new())),
            studio_events,
        })
    }

    pub(crate) fn emit_studio_event(&self, event_type: &str, actor: &str, element_id: Option<u32>, detail: Option<String>) {
        let _ = self.studio_events.send(StudioWsEvent {
            event_type: event_type.to_string(),
            actor: actor.to_string(),
            element_id,
            timestamp_s: unix_now_s(),
            detail,
        });
    }
}

/// Constructs a clean-room multi-discipline showcase building exercising `revcraft-rvt-writer` Phases 1–15.
pub fn build_showcase_writer() -> RvtWriter {
    let mut w = RvtWriter::new_project(2026, "revcraft_studio_showcase.rvt");
    w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
    w.add_level(LevelSpec { id: 1002, name: "Level 2".to_string(), elevation_feet: m_to_ft(3.6), building_story: true });

    let _ = w.add_grid(GridSpec {
        id: 4001,
        label: "A".to_string(),
        curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 9.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: false,
        end_bubble: true,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4002,
        label: "B".to_string(),
        curve: GridCurve::Straight { start_m: [10.0, -1.0], end_m: [10.0, 9.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: false,
        end_bubble: true,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4003,
        label: "1".to_string(),
        curve: GridCurve::Straight { start_m: [-1.0, 0.0], end_m: [11.0, 0.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: true,
        end_bubble: false,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4004,
        label: "2".to_string(),
        curve: GridCurve::Straight { start_m: [-1.0, 8.0], end_m: [11.0, 8.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: true,
        end_bubble: false,
        partition_id: None,
    });

    let _ = w.add_phase(PhaseSpec { id: 5001, name: "Existing".to_string(), description: "Existing core shell".to_string() });
    let _ = w.add_phase(PhaseSpec { id: 5002, name: "Renovation".to_string(), description: "2026 tenant fit-out".to_string() });
    let _ = w.add_phase(PhaseSpec { id: 5003, name: "Future".to_string(), description: "Phase 2 penthouse".to_string() });

    // Ground slab (Floor 2000)
    w.add_element(ElementSpec {
        id: 2000,
        category: CategoryId::Floor,
        placed: true,
        bbox: FeetBox { min: [0.0, 0.0, m_to_ft(-0.25)], max: [m_to_ft(10.0), m_to_ft(8.0), 0.0] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2000, 5001, None);

    // Perimeter Walls (2001 South, 2002 North, 2003 West Existing->Demolished, 2004 New Partition)
    w.add_element(ElementSpec {
        id: 2001,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [0.0, m_to_ft(-0.15), 0.0], max: [m_to_ft(10.0), m_to_ft(0.15), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2001, 5001, None);

    w.add_element(ElementSpec {
        id: 2002,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [0.0, m_to_ft(7.85), 0.0], max: [m_to_ft(10.0), m_to_ft(8.15), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2002, 5001, None);

    w.add_element(ElementSpec {
        id: 2003,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(4.0), m_to_ft(0.2), 0.0], max: [m_to_ft(4.2), m_to_ft(4.5), m_to_ft(3.2)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2003, 5001, Some(5002));

    w.add_element(ElementSpec {
        id: 2004,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(6.5), m_to_ft(0.2), 0.0], max: [m_to_ft(6.7), m_to_ft(7.8), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2004, 5002, None);

    // Structural Columns (2008, 2009) & Beam (2010)
    w.add_element(ElementSpec {
        id: 2008,
        category: CategoryId::Column,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(0.2), m_to_ft(3.8), 0.0], max: [m_to_ft(0.6), m_to_ft(4.2), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2008, 5001, None);

    w.add_element(ElementSpec {
        id: 2009,
        category: CategoryId::Column,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(9.4), m_to_ft(3.8), 0.0], max: [m_to_ft(9.8), m_to_ft(4.2), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2009, 5001, None);

    w.add_element(ElementSpec {
        id: 2010,
        category: CategoryId::Beam,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(0.6), m_to_ft(3.85), m_to_ft(2.6)], max: [m_to_ft(9.4), m_to_ft(4.15), m_to_ft(3.0)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2010, 5002, None);

    // MEP Piping (2011 clear, 2012 intentional clash with Beam 2010) & Supply Duct (2013)
    w.add_element(ElementSpec {
        id: 2011,
        category: CategoryId::Pipe,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(2.0), m_to_ft(1.0), m_to_ft(2.15)], max: [m_to_ft(2.15), m_to_ft(7.0), m_to_ft(2.3)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2011, 5002, None);

    w.add_element(ElementSpec {
        id: 2012,
        category: CategoryId::Pipe,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(5.0), m_to_ft(2.0), m_to_ft(2.7)], max: [m_to_ft(5.15), m_to_ft(5.5), m_to_ft(2.85)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2012, 5002, None);

    w.add_element(ElementSpec {
        id: 2013,
        category: CategoryId::Duct,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(1.0), m_to_ft(6.0), m_to_ft(2.4)], max: [m_to_ft(9.0), m_to_ft(6.45), m_to_ft(2.85)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2013, 5002, None);

    // 2D Floor Plan View & Sheet
    let _ = w.add_view(ViewSpec {
        id: DEFAULT_VIEW_ID,
        name: "Level 1 Coordination Plan".to_string(),
        kind: ViewKind::FloorPlan,
        discipline: ViewDiscipline::Coordination,
        scale: 100,
        level_id: Some(1001),
        phase_id: Some(DEFAULT_PHASE_ID),
        crop_box_m: Some(([-1.0, -1.0, 0.0], [11.0, 9.0, 4.0])),
    });
    let _ = w.add_sheet(SheetSpec {
        id: DEFAULT_SHEET_ID,
        sheet_number: "A101".to_string(),
        sheet_name: "Level 1 Coordination & Fit-Out".to_string(),
        title_block_name: "A2 Metric".to_string(),
        width_mm: 594.0,
        height_mm: 420.0,
        viewports: vec![ViewportPlacementSpec {
            id: 7011,
            view_id: DEFAULT_VIEW_ID,
            detail_number: "1".to_string(),
            title_on_sheet: "Level 1 Coordination Plan".to_string(),
            center_mm: [297.0, 210.0],
        }],
    });

    // Phase 14: 4D CPM Schedule & 5D QTO Cost Rates
    w.add_cost_rate(CostRateSpec {
        id: 14001,
        classification_code: "03-30-00".to_string(),
        description: "Architectural Walls".to_string(),
        category: CategoryId::Wall,
        unit: QtoUnit::SquareMeter,
        unit_cost: 240.0,
        currency: "USD".to_string(),
        waste_factor_pct: 5.0,
    });
    w.add_cost_rate(CostRateSpec {
        id: 14002,
        classification_code: "05-12-00".to_string(),
        description: "Structural Steel Framing".to_string(),
        category: CategoryId::Beam,
        unit: QtoUnit::LinearMeter,
        unit_cost: 420.0,
        currency: "USD".to_string(),
        waste_factor_pct: 3.0,
    });
    w.add_schedule_task_4d(ScheduleTask4DSpec {
        id: 14010,
        wbs_code: "1.1".to_string(),
        name: "Structural Steel Erection".to_string(),
        phase_id: Some(DEFAULT_PHASE_ID),
        start_day: 0,
        duration_days: 10,
        predecessor_task_ids: vec![],
        element_ids: vec![2010],
        percent_complete: 100.0,
    });
    w.add_schedule_task_4d(ScheduleTask4DSpec {
        id: 14011,
        wbs_code: "1.2".to_string(),
        name: "Interior Partitions & MEP Rough-In".to_string(),
        phase_id: Some(DEFAULT_PHASE_ID),
        start_day: 10,
        duration_days: 14,
        predecessor_task_ids: vec![14010],
        element_ids: vec![2004, 2011, 2012, 2013],
        percent_complete: 45.0,
    });

    // Phase 15: Scan-to-BIM Point Cloud, Fabrication Spools & Coordination View
    w.add_point_cloud_scan(PointCloudScanSpec {
        id: DEFAULT_SCAN_ID,
        name: "L1 Terrestrial LiDAR Scan".to_string(),
        format: PointCloudFormat::E57,
        source_path: "scans/l1_showcase.e57".to_string(),
        registration: Transform3D::identity(),
        voxel_size_m: 0.25,
        samples: vec![
            PointCloudSample { position_m: [2.0, -0.15, 1.5], intensity: 4000, classification: 6 },
            PointCloudSample { position_m: [5.0, -0.16, 1.5], intensity: 4100, classification: 6 },
            PointCloudSample { position_m: [8.0, -0.20, 1.5], intensity: 3800, classification: 6 },
            PointCloudSample { position_m: [6.5, 4.0, 1.7], intensity: 4300, classification: 6 },
        ],
    });
    w.add_fabrication_spool(FabricationSpoolSpec {
        id: 15010,
        spool_code: "STL-B1".to_string(),
        name: "Primary Roof Girder".to_string(),
        discipline: FabricationDiscipline::StructuralSteel,
        status: FabricationStatus::IssuedForFab,
        material_grade: "ASTM A992".to_string(),
        member_element_ids: vec![2010],
        shop_weld_count: 8,
        field_weld_count: 4,
        unit_weight_kg_per_m: 58.0,
    });
    w.add_fabrication_spool(FabricationSpoolSpec {
        id: 15011,
        spool_code: "PIP-CHW-01".to_string(),
        name: "Chilled Water Mains".to_string(),
        discipline: FabricationDiscipline::Piping,
        status: FabricationStatus::InShop,
        material_grade: "ASTM A53 Gr B".to_string(),
        member_element_ids: vec![2011, 2012],
        shop_weld_count: 6,
        field_weld_count: 4,
        unit_weight_kg_per_m: 15.2,
    });
    w.add_coordination_view(CoordinationViewSpec {
        id: DEFAULT_COORD_VIEW_ID,
        name: "Struct-MEP Overhead Check".to_string(),
        view_id: DEFAULT_VIEW_ID,
        phase_id: Some(DEFAULT_PHASE_ID),
        clearance_tolerance_m: 0.02,
        discipline_categories: vec![CategoryId::Beam, CategoryId::Pipe, CategoryId::Duct],
    });

    w
}

/// Builds the unified Axum router serving:
/// - `GET /`: Interactive 3D BIM Studio Web/Desktop UI (zero CDN, strict CSP)
/// - `/api/studio/*`: Authenticated dual-engine BIM authoring, exports, analytics & cloud sync
/// - `/healthz`, `/v1/*`: Full merged `revcraft-cloud-workshare` REST + WebSocket API
pub fn build_studio_router(state: StudioState) -> Router {
    let workshare_router = build_workshare_router(state.workshare.clone());
    let studio_routes = Router::new()
        .route("/", get(serve_studio_html))
        .route("/app.js", get(serve_studio_js))
        .route("/api/studio/health", get(studio_health))
        .route("/api/studio/scene", get(get_studio_scene))
        .route("/api/studio/scene/chunks", get(get_studio_scene_chunks))
        .route("/api/studio/elements", post(create_studio_element))
        .route("/api/studio/elements/{id}", patch(update_studio_element).delete(delete_studio_element))
        .route("/api/studio/elements/{id}/meta", patch(update_studio_element_meta))
        .route("/api/studio/families", get(list_studio_families).post(create_studio_family))
        .route("/api/studio/families/{id}", patch(update_studio_family))
        .route("/api/studio/schedules/qto", get(get_studio_schedule_qto))
        .route("/api/studio/export/schedule-csv", get(export_studio_schedule_csv))
        .route("/api/studio/export/schedule-pdf", get(export_studio_schedule_pdf))
        .route("/api/studio/clashes", get(get_studio_clashes))
        .route("/api/studio/clashes/sync-bcf", post(sync_studio_clashes_to_bcf))
        .route("/api/studio/export/clash-csv", get(export_studio_clash_csv))
        .route("/api/studio/export/clash-pdf", get(export_studio_clash_pdf))
        .route("/api/studio/undo", post(undo_studio_action))
        .route("/api/studio/redo", post(redo_studio_action))
        .route("/api/studio/section-box", get(get_section_box).put(update_section_box))
        .route("/api/studio/collaboration", get(get_studio_collaboration))
        .route("/api/studio/presence", post(post_studio_presence))
        .route("/api/studio/bcf/pins", get(list_studio_bcf_pins).post(create_studio_bcf_pin))
        .route("/api/studio/bcf/pins/{id}/transition", post(transition_studio_bcf_pin))
        .route("/api/studio/ws-ticket", post(mint_studio_ws_ticket))
        .route("/api/studio/ws", get(studio_ws_subscribe))
        .route("/api/studio/export/rvt", get(export_studio_rvt))
        .route("/api/studio/export/ifc4", get(export_studio_ifc4))
        .route("/api/studio/export/dxf", get(export_studio_dxf))
        .route("/api/studio/export/svg", get(export_studio_svg))
        .route("/api/studio/export/cobie", get(export_studio_cobie))
        .route("/api/studio/analytics/summary", get(get_studio_analytics))
        .route("/api/studio/engineering/summary", get(get_studio_engineering_summary))
        .route("/api/studio/sheets/pdf", get(phase9::export_studio_sheet_pdf))
        .route("/api/studio/sheets/hlr-svg", get(phase9::export_studio_hlr_svg))
        .route("/api/studio/constraints/solve", post(phase9::solve_studio_constraints))
        .route("/api/studio/datums", get(phase10::list_studio_datums))
        .route("/api/studio/levels", post(phase10::create_studio_level))
        .route("/api/studio/levels/{id}", patch(phase10::update_studio_level))
        .route("/api/studio/grids", post(phase10::create_studio_grid))
        .route("/api/studio/openings", post(phase10::create_studio_hosted_opening))
        .route("/api/studio/rooms/detect", post(phase11::detect_studio_rooms))
        .route("/api/studio/schedules/rooms", get(phase11::get_studio_room_schedule))
        .route("/api/studio/walls/joins", post(phase12::analyze_studio_wall_joins))
        .route("/api/studio/curtain-walls", post(phase13::create_studio_curtain_wall))
        .route("/api/studio/schedules/curtain-walls", get(phase13::get_studio_curtain_wall_schedule))
        .route("/api/studio/stairs", post(phase14::create_studio_stair))
        .route("/api/studio/schedules/stairs", get(phase14::get_studio_stair_schedule))
        .route("/api/studio/structural/framing-bays", post(phase15::create_studio_framing_bay))
        .route("/api/studio/schedules/structural-framing", get(phase15::get_studio_framing_schedule))
        .route("/api/studio/roofs", post(phase16::create_studio_roof))
        .route("/api/studio/schedules/roofs", get(phase16::get_studio_roof_schedule))
        .route("/api/studio/mep/runs", post(phase17::create_studio_mep_run))
        .route("/api/studio/schedules/mep", get(phase17::get_studio_mep_schedule))
        .route("/api/studio/sheets", post(phase18::create_studio_sheet))
        .route("/api/studio/sheets/{id}/svg", get(phase18::get_studio_sheet_svg))
        .route("/api/studio/schedules/sheets", get(phase18::get_studio_sheet_schedule))
        .route("/api/studio/rebar/cages", post(phase19::create_studio_rebar_cage))
        .route("/api/studio/schedules/rebar", get(phase19::get_studio_rebar_schedule))
        .route("/api/studio/site/toposurfaces", post(phase20::create_studio_toposurface))
        .route("/api/studio/site/pads", post(phase20::create_studio_building_pad))
        .route("/api/studio/schedules/site", get(phase20::get_studio_site_schedule))
        .route("/api/studio/schedule4d/tasks", post(phase21::create_studio_schedule_task_4d))
        .route("/api/studio/schedule4d/cost-rates", post(phase21::create_studio_cost_rate))
        .route("/api/studio/schedules/4d5d", get(phase21::get_studio_4d5d_schedule))
        .route("/api/studio/energy/spaces", post(phase22::create_studio_energy_space))
        .route("/api/studio/energy/zones", post(phase22::create_studio_hvac_zone))
        .route("/api/studio/schedules/energy", get(phase22::get_studio_energy_schedule))
        .route("/api/studio/export/gbxml", get(phase22::export_studio_gbxml))
        .route("/api/studio/scan/point-clouds", post(phase23::register_studio_point_cloud))
        .route("/api/studio/scan/deviations", get(phase23::get_studio_scan_deviations))
        .route("/api/studio/fabrication/spools", post(phase23::create_studio_fabrication_spool))
        .route("/api/studio/schedules/fabrication", get(phase23::get_studio_fabrication_schedule))
        .route("/api/studio/schedules/renovation-delta", get(phase23::get_studio_renovation_delta))
        .route("/api/studio/coordination/views", get(phase23::get_studio_coordination_views).post(phase23::create_studio_coordination_view))
        .route("/api/studio/design-options", get(phase24::get_studio_design_options).post(phase24::create_studio_design_option))
        .route("/api/studio/revisions", post(phase24::create_studio_revision))
        .route("/api/studio/schedules/revisions", get(phase24::get_studio_revision_schedule))
        .route("/api/studio/audit/model-health", get(phase24::get_studio_model_health_audit))
        .route("/api/studio/parameters/bulk-edit", post(phase24::bulk_edit_studio_parameters))
        .route("/api/studio/areas", get(phase25::get_studio_areas).post(phase25::create_studio_area_plan))
        .route("/api/studio/assemblies", get(phase25::get_studio_assemblies).post(phase25::create_studio_assembly))
        .route("/api/studio/takeoff/quantities", get(phase25::get_studio_quantity_takeoff))
        .route("/api/studio/audit/ifc4-validation", get(phase25::get_studio_ifc4_validation))
        .route("/api/studio/walls/layout", post(phase26::create_studio_wall_layout))
        .route("/api/studio/keynotes", get(phase26::get_studio_keynotes).post(phase26::create_studio_keynote))
        .route("/api/studio/connections/steel", get(phase26::get_studio_steel_connections).post(phase26::create_studio_steel_connection))
        .route("/api/studio/schedules/custom", get(phase27::get_studio_custom_schedules).post(phase27::create_studio_custom_schedule))
        .route("/api/studio/view-templates", get(phase27::get_studio_view_templates).post(phase27::create_studio_view_template))
        .route("/api/studio/coordinates", get(phase27::get_studio_coordinates).put(phase27::update_studio_coordinates))
        .route("/api/studio/links", get(phase27::get_studio_rvt_links).post(phase27::create_studio_rvt_link))
        .route("/api/studio/view-filters", get(phase28::get_studio_view_filters).post(phase28::create_studio_view_filter))
        .route("/api/studio/color-fill-schemes", get(phase28::get_studio_color_fill_schemes).post(phase28::create_studio_color_fill_scheme))
        .route("/api/studio/model-groups", get(phase28::get_studio_model_groups).post(phase28::create_studio_model_group))
        .route("/api/studio/detailing", get(phase28::get_studio_detailing).post(phase28::create_studio_detailing))
        .route("/api/studio/analytical/model", get(phase29::get_studio_analytical_model).post(phase29::create_studio_analytical_entity))
        .route(
            "/api/studio/mep/electrical-circuits",
            get(phase29::get_studio_electrical_circuits).post(phase29::create_studio_electrical_circuit),
        )
        .route(
            "/api/studio/families/formulas",
            get(phase29::get_studio_family_formulas).post(phase29::create_studio_family_formula_or_constraint),
        )
        .route("/api/studio/families/formulas/evaluate", post(phase29::evaluate_studio_family_formulas))
        .route("/api/studio/documentation/sheet-details", get(phase29::get_studio_sheet_details).post(phase29::create_studio_sheet_detail))
        .route("/api/studio/scope-boxes", get(phase30::get_studio_scope_boxes).post(phase30::create_studio_scope_box))
        .route("/api/studio/shared-parameters", get(phase30::get_studio_shared_parameters).post(phase30::create_studio_shared_parameter))
        .route("/api/studio/linked-models", get(phase30::get_studio_linked_models).post(phase30::create_studio_linked_model))
        .route("/api/studio/code-compliance", get(phase30::get_studio_code_compliance).post(phase30::post_studio_code_compliance))
        .route("/api/studio/phase-filters", get(phase31::get_studio_phase_filters).post(phase31::create_studio_phase_filter))
        .route("/api/studio/materials", get(phase31::get_studio_materials).post(phase31::create_studio_material))
        .route("/api/studio/model-warnings", get(phase31::get_studio_model_warnings).post(phase31::update_studio_model_warning))
        .route(
            "/api/studio/structural-code-check",
            get(phase31::get_studio_structural_code_check).post(phase31::post_studio_structural_code_check),
        )
        .route("/api/studio/mep/network-solve", post(phase32::post_studio_mep_network_solve))
        .route("/api/studio/schedule/evm", post(phase32::post_studio_4d_evm_schedule))
        .route("/api/studio/structural/fea", post(phase32::post_studio_structural_fea))
        .route("/api/studio/energy/bem", post(phase32::post_studio_bem_daylight))
        .route("/api/studio/pointcloud/analyze", post(phase33::post_studio_pointcloud_analyze))
        .route("/api/studio/acoustics/rt60", post(phase33::post_studio_room_acoustics))
        .route("/api/studio/structural/bbs", post(phase33::post_studio_rebar_bbs))
        .route("/api/studio/structural/saf-export", post(phase33::post_studio_saf_export))
        .route("/api/studio/thermal/iso6946", post(phase34::post_studio_iso6946_thermal))
        .route("/api/studio/views/hlr-section", post(phase34::post_studio_hlr_section))
        .route("/api/studio/infra/ifc43-alignment", post(phase34::post_studio_ifc43_alignment))
        .route("/api/studio/geometry/parametric-solids", post(phase34::post_studio_parametric_solids))
        .route("/api/studio/geometry/curved-wall", post(phase35::post_studio_curved_wall))
        .route("/api/studio/geometry/wall-joins", post(phase35::post_studio_wall_joins))
        .route("/api/studio/views/sheet-svg", post(phase35::post_studio_sheet_svg))
        .route("/api/studio/audit/rvt-forensics", post(phase35::post_studio_rvt_forensics))
        .route("/api/studio/structural/rebar-cage", post(phase36::post_studio_rebar_cage))
        .route("/api/studio/coordination/obb-clash", post(phase36::post_studio_obb_clash))
        .route("/api/studio/mep/size-segment", post(phase36::post_studio_mep_size_segment))
        .route("/api/studio/qto/csi-takeoff", post(phase36::post_studio_csi_qto))
        .route("/api/studio/formulas/solve", post(phase37::post_studio_solve_formulas))
        .route("/api/studio/structural/saf-model", post(phase37::post_studio_saf_model))
        .route("/api/studio/geometry/polygon-analysis", post(phase37::post_studio_polygon_analysis))
        .route("/api/studio/coordination/map-conversion", post(phase37::post_studio_map_conversion))
        .route("/api/studio/structural/member-design", post(phase38::post_studio_design_rc_member))
        .route("/api/studio/structural/rebar-shape", post(phase38::post_studio_calculate_rebar_shape))
        .route("/api/studio/mep/pipe-headloss", post(phase38::post_studio_pipe_headloss))
        .route("/api/studio/energy/envelope-transfer", post(phase38::post_studio_envelope_transfer))
        .route("/api/studio/pointcloud/downsample", post(phase39::post_studio_downsample_point_cloud))
        .route("/api/studio/energy/monthly-simulation", post(phase39::post_studio_simulate_monthly_energy))
        .route("/api/studio/mep/duct-equivalence", post(phase39::post_studio_calculate_duct_equivalence))
        .route("/api/studio/geometry/arc-3pt", post(phase39::post_studio_resolve_arc_3pt))
        .route("/api/studio/ifc/guid", post(phase40::post_studio_generate_ifc_guid))
        .route("/api/studio/geometry/grid-stations", post(phase40::post_studio_compute_grid_stations))
        .route("/api/studio/mep/system-topology", post(phase40::post_studio_analyze_mep_topology))
        .route("/api/studio/geometry/dimension-chain", post(phase40::post_studio_compute_dimension_chain))
        .route("/api/studio/energy/daylight-factor", post(phase41::post_studio_daylight_factor))
        .route("/api/studio/schedule4d/pdm-evm", post(phase41::post_studio_pdm_evm))
        .route("/api/studio/geometry/line-intersect", post(phase41::post_studio_line_intersect_2d))
        .route("/api/studio/ifc/quantity-set", post(phase41::post_studio_ifc_quantity_set))
        .route("/api/studio/structural/w-shape-section", post(phase42::post_studio_w_shape_section))
        .route("/api/studio/mep/duct-tree", post(phase42::post_studio_duct_tree))
        .route("/api/studio/mep/pipe-network", post(phase42::post_studio_pipe_network))
        .route("/api/studio/ifc/property-set", post(phase42::post_studio_ifc_property_set))
        .route("/api/studio/cloud/status", get(get_cloud_status))
        .route("/api/studio/cloud/sync", post(sync_studio_to_cloud))
        .route("/api/studio/mcp", post(phase8::handle_studio_mcp_http))
        .layer(DefaultBodyLimit::max(MAX_STUDIO_BODY_BYTES))
        .route("/api/studio/import/ifc", post(import_studio_ifc).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)))
        .route("/api/studio/import/rvt", post(import_studio_rvt).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)))
        .with_state(state);

    studio_routes.merge(workshare_router)
}

pub(crate) fn require_studio_role_with_member_role(
    state: &StudioState,
    headers: &HeaderMap,
    min_role: Role,
) -> Result<(AuthenticatedPrincipal, Role), (StatusCode, String)> {
    let auth_hdr = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let api_key_hdr = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    let principal = state
        .workshare
        .auth
        .authenticate(auth_hdr, api_key_hdr, unix_now_s())
        .map_err(|e| (StatusCode::UNAUTHORIZED, format!("authentication failed: {e}")))?;
    principal.check_project_scope(&state.project_id).map_err(|e| (StatusCode::FORBIDDEN, format!("project scope denied: {e}")))?;
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("project load failed: {e}")))?;
    let role = project
        .members
        .get(&principal.user)
        .copied()
        .ok_or_else(|| (StatusCode::FORBIDDEN, format!("actor '{}' is not a project member", principal.user)))?;
    let allowed = match min_role {
        Role::Viewer => true,
        Role::Reviewer => matches!(role, Role::Reviewer | Role::Editor | Role::Admin),
        Role::Editor => matches!(role, Role::Editor | Role::Admin),
        Role::Admin => matches!(role, Role::Admin),
    };
    if !allowed {
        return Err((StatusCode::FORBIDDEN, format!("role {role:?} insufficient; requires {min_role:?}")));
    }
    Ok((principal, role))
}

pub(crate) fn require_studio_role(
    state: &StudioState,
    headers: &HeaderMap,
    min_role: Role,
) -> Result<AuthenticatedPrincipal, (StatusCode, String)> {
    Ok(require_studio_role_with_member_role(state, headers, min_role)?.0)
}

async fn serve_studio_html() -> Response {
    let mut res = (StatusCode::OK, STUDIO_APP_HTML).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(HeaderName::from_static("content-security-policy"), HeaderValue::from_static(STUDIO_CSP));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    h.insert(HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY"));
    h.insert(HeaderName::from_static("cache-control"), HeaderValue::from_static("no-store"));
    res
}

async fn serve_studio_js() -> Response {
    let mut res = (StatusCode::OK, STUDIO_APP_JS).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    h.insert(HeaderName::from_static("cache-control"), HeaderValue::from_static("no-store"));
    res
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioHealthResponse {
    pub status: String,
    pub engine: String,
    pub version: String,
    pub project_id: String,
}

async fn studio_health(State(state): State<StudioState>) -> Json<StudioHealthResponse> {
    Json(StudioHealthResponse {
        status: "ok".to_string(),
        engine: "revcraft-studio-ui".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        project_id: state.project_id,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneElementDto {
    pub id: u32,
    pub category: String,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    #[serde(default)]
    pub yaw_rad: f64,
    pub color_hex: String,
    pub phase_created: Option<String>,
    pub phase_demolished: Option<String>,
    #[serde(default)]
    pub mark: String,
    #[serde(default)]
    pub type_id: Option<u32>,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub level_name: String,
    #[serde(default)]
    pub comments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_wall_id: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioSceneResponse {
    pub project_name: String,
    pub revit_release: u32,
    pub level_count: usize,
    pub grid_count: usize,
    pub elements: Vec<SceneElementDto>,
    pub point_cloud_samples_m: Vec<[f64; 3]>,
    #[serde(default)]
    pub undo_depth: usize,
    #[serde(default)]
    pub redo_depth: usize,
    #[serde(default)]
    pub section_box: StudioSectionBox,
}

async fn get_studio_scene(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<StudioSceneResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_scene_inner(&state)?))
}

pub(crate) fn get_studio_scene_inner(state: &StudioState) -> Result<StudioSceneResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let phase_names: BTreeMap<u32, String> = w.phases.iter().map(|p| (p.id, p.name.clone())).collect();
    let elem_phases: BTreeMap<u32, (Option<String>, Option<String>)> = w
        .element_phases
        .iter()
        .map(|ep| {
            let c = phase_names.get(&ep.created_phase_id).cloned();
            let d = ep.demolished_phase_id.and_then(|did| phase_names.get(&did).cloned());
            (ep.element_id, (c, d))
        })
        .collect();

    let native_yaws = build_native_yaw_map(&w);
    let elements = w
        .elements
        .iter()
        .filter(|e| e.placed && is_3d_model_category(e.category))
        .map(|e| {
            let (pc, pd) = elem_phases.get(&e.id).cloned().unwrap_or((None, None));
            let (mark, type_id, type_name, level_name, comments) = resolve_element_display_meta(&cat, e);
            SceneElementDto {
                id: e.id,
                category: format!("{:?}", e.category),
                bbox_min_m: [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])],
                bbox_max_m: [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])],
                yaw_rad: resolve_element_yaw_rad_with_map(&native_yaws, &cat, e.id),
                color_hex: category_color_hex(e.category).to_string(),
                phase_created: pc,
                phase_demolished: pd,
                mark,
                type_id,
                type_name,
                level_name,
                comments,
                host_wall_id: cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id),
            }
        })
        .collect();
    drop(cat);

    let mut point_cloud_samples_m = Vec::new();
    for scan in &w.point_clouds {
        for s in &scan.samples {
            point_cloud_samples_m.push(scan.registration.transform_point_m(s.position_m));
        }
    }

    let (undo_depth, redo_depth) = {
        let h = state.history.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        (h.undo_stack.len(), h.redo_stack.len())
    };
    let section_box =
        state.section_box.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?.clone();

    Ok(StudioSceneResponse {
        project_name: w.info.last_save_path.clone(),
        revit_release: w.info.release,
        level_count: w.levels.len(),
        grid_count: w.grids.len(),
        elements,
        point_cloud_samples_m,
        undo_depth,
        redo_depth,
        section_box,
    })
}

#[derive(Debug, Deserialize)]
pub struct CreateElementRequest {
    pub id: Option<u32>,
    pub category: String,
    pub level_id: Option<u32>,
    #[serde(default)]
    pub type_id: Option<u32>,
    pub x_m: f64,
    pub y_m: f64,
    pub z_m: f64,
    pub length_x_m: f64,
    pub width_y_m: f64,
    pub height_z_m: f64,
    #[serde(default)]
    pub yaw_deg: Option<f64>,
}

pub(crate) fn parse_supported_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim() {
        "Wall" => Ok(CategoryId::Wall),
        "Floor" => Ok(CategoryId::Floor),
        "Roof" => Ok(CategoryId::Roof),
        "Door" => Ok(CategoryId::Door),
        "Window" => Ok(CategoryId::Window),
        "Column" => Ok(CategoryId::Column),
        "StructuralColumn" => Ok(CategoryId::StructuralColumn),
        "StructuralFoundation" => Ok(CategoryId::StructuralFoundation),
        "Beam" => Ok(CategoryId::Beam),
        "Pipe" => Ok(CategoryId::Pipe),
        "Duct" => Ok(CategoryId::Duct),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported category '{other}'"))),
    }
}

pub(crate) fn validate_coord(name: &str, v: f64) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || !(-MAX_COORD_M..=MAX_COORD_M).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within [-{MAX_COORD_M}, {MAX_COORD_M}]")));
    }
    Ok(())
}

fn validate_dim(name: &str, v: f64) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within [{MIN_DIM_M}, {MAX_DIM_M}]")));
    }
    Ok(())
}

async fn create_studio_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateElementRequest>,
) -> Result<(StatusCode, Json<SceneElementDto>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_studio_element_inner(&state, &principal.user, req)?)))
}

pub(crate) fn create_studio_element_inner(
    state: &StudioState,
    actor: &str,
    req: CreateElementRequest,
) -> Result<SceneElementDto, (StatusCode, String)> {
    let category = parse_supported_category(&req.category)?;
    validate_coord("x_m", req.x_m)?;
    validate_coord("y_m", req.y_m)?;
    validate_coord("z_m", req.z_m)?;
    validate_dim("length_x_m", req.length_x_m)?;
    validate_dim("width_y_m", req.width_y_m)?;
    validate_dim("height_z_m", req.height_z_m)?;
    let yaw_rad_opt = match req.yaw_deg {
        Some(deg) => Some(validate_yaw_deg(deg)?),
        None => None,
    };
    ensure_workset_not_locked_by_other(state, actor, workset_for_category(category))?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if w.elements.len() >= MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("element limit ({MAX_STUDIO_ELEMENTS}) reached")));
    }
    if let Some(tid) = req.type_id {
        let fam = cat.families.get(&tid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("family type {tid} not found")))?;
        if fam.category != canonical_category_name(category) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("family type {tid} ({}) does not match element category {}", fam.category, canonical_category_name(category)),
            ));
        }
    }
    let level_id = req.level_id.unwrap_or(1001);
    if !w.levels.iter().any(|l| l.id == level_id) {
        return Err((StatusCode::BAD_REQUEST, format!("level_id {level_id} not found")));
    }
    let new_id = match req.id {
        Some(0) => return Err((StatusCode::BAD_REQUEST, "id must be non-zero".to_string())),
        Some(id) => {
            if w.elements.iter().any(|e| e.id == id) {
                return Err((StatusCode::CONFLICT, format!("element id {id} already exists")));
            }
            id
        }
        None => w.elements.iter().map(|e| e.id).max().unwrap_or(2000).saturating_add(1),
    };

    let min_m = [req.x_m, req.y_m, req.z_m];
    let max_m = [req.x_m + req.length_x_m, req.y_m + req.width_y_m, req.z_m + req.height_z_m];
    let spec = ElementSpec {
        id: new_id,
        category,
        placed: true,
        bbox: FeetBox {
            min: [m_to_ft(min_m[0]), m_to_ft(min_m[1]), m_to_ft(min_m[2])],
            max: [m_to_ft(max_m[0]), m_to_ft(max_m[1]), m_to_ft(max_m[2])],
        },
        refs: vec![u64::from(level_id)],
    };
    w.add_element(spec.clone());
    let _ = w.assign_element_phase(new_id, DEFAULT_PHASE_ID, None);
    let assigned_phase = w.element_phases.iter().find(|ep| ep.element_id == new_id).cloned();
    let phase_created = w.phases.iter().find(|p| p.id == DEFAULT_PHASE_ID).map(|p| p.name.clone());
    let created_meta = if req.type_id.is_some() || yaw_rad_opt.is_some() {
        let level_name = w.levels.iter().find(|l| l.id == level_id).map(|l| l.name.clone()).unwrap_or_else(|| "Level 1".to_string());
        let m = StudioElementMetadata {
            type_id: req.type_id,
            mark: default_mark_for_element(category, new_id),
            level_name,
            comments: String::new(),
            unit_cost_override_usd: None,
            yaw_rad: yaw_rad_opt,
            host_wall_id: None,
        };
        cat.element_meta.insert(new_id, m.clone());
        Some(m)
    } else {
        None
    };
    let (mark, type_id, type_name, level_name, comments) = resolve_element_display_meta(&cat, &spec);
    let resolved_yaw_rad = resolve_element_yaw_rad(&w, &cat, new_id);
    hist.push_undo(StudioCommand::Created { element: spec, phase: assigned_phase, meta: created_meta });
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("element_created", actor, Some(new_id), Some(format!("{category:?}")));

    Ok(SceneElementDto {
        id: new_id,
        category: format!("{category:?}"),
        bbox_min_m: min_m,
        bbox_max_m: max_m,
        yaw_rad: resolved_yaw_rad,
        color_hex: category_color_hex(category).to_string(),
        phase_created,
        phase_demolished: None,
        mark,
        type_id,
        type_name,
        level_name,
        comments,
        host_wall_id: None,
    })
}

#[derive(Debug, Deserialize)]
pub struct UpdateElementRequest {
    pub x_m: Option<f64>,
    pub y_m: Option<f64>,
    pub z_m: Option<f64>,
    pub length_x_m: Option<f64>,
    pub width_y_m: Option<f64>,
    pub height_z_m: Option<f64>,
    #[serde(default)]
    pub yaw_deg: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteElementResponse {
    pub deleted_id: u32,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UndoRedoResponse {
    pub action: String,
    pub element_id: u32,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub scene_element_count: usize,
}

pub(crate) fn scene_element_dto_from_writer(w: &RvtWriter, cat: &StudioCatalog, e: &ElementSpec) -> SceneElementDto {
    let phase_names: BTreeMap<u32, String> = w.phases.iter().map(|p| (p.id, p.name.clone())).collect();
    let (pc, pd) = w
        .element_phases
        .iter()
        .find(|ep| ep.element_id == e.id)
        .map(|ep| (phase_names.get(&ep.created_phase_id).cloned(), ep.demolished_phase_id.and_then(|d| phase_names.get(&d).cloned())))
        .unwrap_or((None, None));
    let (mark, type_id, type_name, level_name, comments) = resolve_element_display_meta(cat, e);
    SceneElementDto {
        id: e.id,
        category: format!("{:?}", e.category),
        bbox_min_m: [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])],
        bbox_max_m: [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])],
        yaw_rad: resolve_element_yaw_rad(w, cat, e.id),
        color_hex: category_color_hex(e.category).to_string(),
        phase_created: pc,
        phase_demolished: pd,
        mark,
        type_id,
        type_name,
        level_name,
        comments,
        host_wall_id: cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id),
    }
}

async fn update_studio_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
    Json(req): Json<UpdateElementRequest>,
) -> Result<Json<SceneElementDto>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(update_studio_element_inner(&state, &principal.user, id, req)?))
}

pub(crate) fn update_studio_element_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
    req: UpdateElementRequest,
) -> Result<SceneElementDto, (StatusCode, String)> {
    if let Some(v) = req.x_m {
        validate_coord("x_m", v)?;
    }
    if let Some(v) = req.y_m {
        validate_coord("y_m", v)?;
    }
    if let Some(v) = req.z_m {
        validate_coord("z_m", v)?;
    }
    if let Some(v) = req.length_x_m {
        validate_dim("length_x_m", v)?;
    }
    if let Some(v) = req.width_y_m {
        validate_dim("width_y_m", v)?;
    }
    if let Some(v) = req.height_z_m {
        validate_dim("height_z_m", v)?;
    }
    let new_yaw_opt = match req.yaw_deg {
        Some(deg) => Some(validate_yaw_deg(deg)?),
        None => None,
    };

    // Perform synchronous SQLite workset-lease check outside the writer/history/catalog write locks.
    let target_ws = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w_ro
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element id {id} not found")))?;
        workset_for_category(el.category)
    };
    ensure_workset_not_locked_by_other(state, actor, target_ws)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = w
        .elements
        .iter()
        .position(|e| e.id == id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element id {id} not found")))?;
    let actual_ws = workset_for_category(w.elements[idx].category);
    if actual_ws != target_ws {
        return Err((StatusCode::CONFLICT, "element category changed concurrently; retry request".to_string()));
    }

    let before = w.elements[idx].clone();
    let cur_min = [ft_to_m(before.bbox.min[0]), ft_to_m(before.bbox.min[1]), ft_to_m(before.bbox.min[2])];
    let cur_dim = [
        (ft_to_m(before.bbox.max[0]) - cur_min[0]).max(MIN_DIM_M),
        (ft_to_m(before.bbox.max[1]) - cur_min[1]).max(MIN_DIM_M),
        (ft_to_m(before.bbox.max[2]) - cur_min[2]).max(MIN_DIM_M),
    ];
    let new_min = [req.x_m.unwrap_or(cur_min[0]), req.y_m.unwrap_or(cur_min[1]), req.z_m.unwrap_or(cur_min[2])];
    let new_dim = [req.length_x_m.unwrap_or(cur_dim[0]), req.width_y_m.unwrap_or(cur_dim[1]), req.height_z_m.unwrap_or(cur_dim[2])];
    let new_max = [new_min[0] + new_dim[0], new_min[1] + new_dim[1], new_min[2] + new_dim[2]];
    validate_coord("max_x_m", new_max[0])?;
    validate_coord("max_y_m", new_max[1])?;
    validate_coord("max_z_m", new_max[2])?;

    let dx_m = new_min[0] - cur_min[0];
    let dy_m = new_min[1] - cur_min[1];
    let dz_m = new_min[2] - cur_min[2];
    let all_hosted_indices: Vec<usize> = if before.category == CategoryId::Wall {
        w.elements
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.placed
                    && matches!(e.category, CategoryId::Door | CategoryId::Window)
                    && cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id) == Some(id)
            })
            .map(|(i, _)| i)
            .collect()
    } else {
        Vec::new()
    };
    let before_yaw = cat.element_meta.get(&id).and_then(|m| m.yaw_rad);
    if !all_hosted_indices.is_empty() {
        if let Some(new_yaw) = new_yaw_opt
            && (new_yaw - before_yaw.unwrap_or(0.0)).abs() > 1e-6
        {
            return Err((StatusCode::CONFLICT, format!("cannot rotate wall {id} while it has hosted openings")));
        }
        let wall_yaw = before_yaw.unwrap_or(0.0);
        let (cy, sy) = (wall_yaw.cos(), wall_yaw.sin());
        let wcx = 0.5 * (new_min[0] + new_max[0]);
        let wcy = 0.5 * (new_min[1] + new_max[1]);
        let whx = 0.5 * (new_max[0] - new_min[0]);
        let why = 0.5 * (new_max[1] - new_min[1]);
        for &h_idx in &all_hosted_indices {
            let h_el = &w.elements[h_idx];
            let h_ws = workset_for_category(h_el.category);
            if h_ws != target_ws {
                ensure_workset_not_locked_by_other(state, actor, h_ws)?;
            }
            let mut nmin = [0.0_f64; 3];
            let mut nmax = [0.0_f64; 3];
            for axis in 0..3 {
                let delta = [dx_m, dy_m, dz_m][axis];
                nmin[axis] = ft_to_m(h_el.bbox.min[axis]) + delta;
                nmax[axis] = ft_to_m(h_el.bbox.max[axis]) + delta;
                validate_coord("hosted_min_m", nmin[axis])?;
                validate_coord("hosted_max_m", nmax[axis])?;
            }
            let hcx = 0.5 * (nmin[0] + nmax[0]);
            let hcy = 0.5 * (nmin[1] + nmax[1]);
            let hhx = 0.5 * (nmax[0] - nmin[0]);
            let hhy = 0.5 * (nmax[1] - nmin[1]);
            let local_x = (hcx - wcx) * cy + (hcy - wcy) * sy;
            let local_y = -(hcx - wcx) * sy + (hcy - wcy) * cy;
            if local_x.abs() + hhx > whx + 1e-6
                || local_y.abs() + hhy > why + 1e-6
                || nmin[2] < new_min[2] - 1e-6
                || nmax[2] > new_max[2] + 1e-6
            {
                return Err((StatusCode::CONFLICT, format!("resizing wall {id} would leave hosted opening {} out of bounds", h_el.id)));
            }
        }
    }
    let hosted_indices: Vec<usize> = if !all_hosted_indices.is_empty() && (dx_m.abs() > 1e-9 || dy_m.abs() > 1e-9 || dz_m.abs() > 1e-9) {
        all_hosted_indices
    } else {
        Vec::new()
    };

    w.elements[idx].bbox = FeetBox {
        min: [m_to_ft(new_min[0]), m_to_ft(new_min[1]), m_to_ft(new_min[2])],
        max: [m_to_ft(new_max[0]), m_to_ft(new_max[1]), m_to_ft(new_max[2])],
    };
    let after = w.elements[idx].clone();
    let after_yaw = if let Some(new_yaw) = new_yaw_opt {
        let entry = cat.element_meta.entry(id).or_insert_with(|| StudioElementMetadata {
            type_id: None,
            mark: default_mark_for_element(after.category, id),
            level_name: "Level 1".to_string(),
            comments: String::new(),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        });
        entry.yaw_rad = Some(new_yaw);
        Some(new_yaw)
    } else {
        before_yaw
    };
    let dto = scene_element_dto_from_writer(&w, &cat, &after);
    if hosted_indices.is_empty() {
        hist.push_undo(StudioCommand::Updated { before, after, before_yaw, after_yaw });
    } else {
        let mut changes = Vec::with_capacity(1 + hosted_indices.len());
        changes.push((before, after));
        let d_ft = [m_to_ft(dx_m), m_to_ft(dy_m), m_to_ft(dz_m)];
        for h_idx in hosted_indices {
            let h_before = w.elements[h_idx].clone();
            for (axis, delta_ft) in d_ft.iter().enumerate() {
                w.elements[h_idx].bbox.min[axis] += *delta_ft;
                w.elements[h_idx].bbox.max[axis] += *delta_ft;
            }
            let h_after = w.elements[h_idx].clone();
            changes.push((h_before, h_after));
        }
        hist.push_undo(StudioCommand::BatchUpdated { changes });
    }
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("element_updated", actor, Some(id), None);
    Ok(dto)
}

async fn delete_studio_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<DeleteElementResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_studio_element_inner(&state, &principal.user, id)?))
}

pub(crate) fn delete_studio_element_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
) -> Result<DeleteElementResponse, (StatusCode, String)> {
    let target_ws = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w_ro
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element id {id} not found")))?;
        workset_for_category(el.category)
    };
    ensure_workset_not_locked_by_other(state, actor, target_ws)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = w
        .elements
        .iter()
        .position(|e| e.id == id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element id {id} not found")))?;
    let actual_ws = workset_for_category(w.elements[idx].category);
    if actual_ws != target_ws {
        return Err((StatusCode::CONFLICT, "element category changed concurrently; retry request".to_string()));
    }
    if w.elements[idx].category == CategoryId::Wall {
        let hosted_count = w
            .elements
            .iter()
            .filter(|e| {
                e.placed
                    && matches!(e.category, CategoryId::Door | CategoryId::Window)
                    && cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id) == Some(id)
            })
            .count();
        if hosted_count > 0 {
            return Err((StatusCode::CONFLICT, format!("cannot delete wall {id}: remove its {hosted_count} hosted opening(s) first")));
        }
    }
    let hosted_rebar_count = w.rebars.iter().filter(|r| r.host_element_id == id).count();
    if hosted_rebar_count > 0 {
        return Err((
            StatusCode::CONFLICT,
            format!("cannot delete element {id}: remove its {hosted_rebar_count} hosted rebar set(s) first"),
        ));
    }
    let removed = w.elements.remove(idx);
    let phase = w.element_phases.iter().position(|ep| ep.element_id == id).map(|p_idx| w.element_phases.remove(p_idx));
    let meta = cat.element_meta.remove(&id);
    hist.push_undo(StudioCommand::Deleted { element: removed, phase, meta });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("element_deleted", actor, Some(id), None);
    Ok(DeleteElementResponse { deleted_id: id, undo_depth, redo_depth })
}

fn apply_command_inverse(w: &mut RvtWriter, cat: &mut StudioCatalog, cmd: &StudioCommand) -> u32 {
    match cmd {
        StudioCommand::Created { element, .. } => {
            w.elements.retain(|e| e.id != element.id);
            w.element_phases.retain(|ep| ep.element_id != element.id);
            cat.element_meta.remove(&element.id);
            element.id
        }
        StudioCommand::Updated { before, before_yaw, after_yaw, .. } => {
            if let Some(existing) = w.elements.iter_mut().find(|e| e.id == before.id) {
                *existing = before.clone();
            } else {
                w.elements.push(before.clone());
            }
            if before_yaw != after_yaw {
                if let Some(entry) = cat.element_meta.get_mut(&before.id) {
                    entry.yaw_rad = *before_yaw;
                } else if let Some(y) = before_yaw {
                    cat.element_meta.insert(
                        before.id,
                        StudioElementMetadata {
                            type_id: None,
                            mark: default_mark_for_element(before.category, before.id),
                            level_name: "Level 1".to_string(),
                            comments: String::new(),
                            unit_cost_override_usd: None,
                            yaw_rad: Some(*y),
                            host_wall_id: None,
                        },
                    );
                }
            }
            before.id
        }
        StudioCommand::BatchUpdated { changes } => {
            for (before, _) in changes {
                if let Some(existing) = w.elements.iter_mut().find(|e| e.id == before.id) {
                    *existing = before.clone();
                } else {
                    w.elements.push(before.clone());
                }
            }
            changes.first().map_or(0, |(b, _)| b.id)
        }
        StudioCommand::Deleted { element, phase, meta } => {
            w.elements.retain(|e| e.id != element.id);
            w.elements.push(element.clone());
            if let Some(ep) = phase {
                w.element_phases.retain(|x| x.element_id != ep.element_id);
                w.element_phases.push(*ep);
            }
            if let Some(m) = meta {
                cat.element_meta.insert(element.id, m.clone());
            }
            element.id
        }
        StudioCommand::Imported { replaced_elements, replaced_phases, added_elements, .. } => {
            let added_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            w.elements.retain(|e| !added_ids.contains(&e.id));
            w.element_phases.retain(|ep| !added_ids.contains(&ep.element_id));
            for id in &added_ids {
                cat.element_meta.remove(id);
            }
            for e in replaced_elements {
                w.elements.retain(|x| x.id != e.id);
                w.elements.push(e.clone());
            }
            for ep in replaced_phases {
                w.element_phases.retain(|x| x.element_id != ep.element_id);
                w.element_phases.push(*ep);
            }
            added_elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::LevelCreated { level } => {
            w.levels.retain(|l| l.id != level.id);
            level.id
        }
        StudioCommand::LevelUpdated { before_level, element_changes, meta_level_name_changes, .. } => {
            if let Some(existing) = w.levels.iter_mut().find(|l| l.id == before_level.id) {
                *existing = before_level.clone();
            } else {
                w.levels.push(before_level.clone());
            }
            for (before, _) in element_changes {
                if let Some(existing) = w.elements.iter_mut().find(|e| e.id == before.id) {
                    *existing = before.clone();
                } else {
                    w.elements.push(before.clone());
                }
            }
            for (el_id, _, old_name, _) in meta_level_name_changes {
                if let Some(meta) = cat.element_meta.get_mut(el_id) {
                    meta.level_name = old_name.clone();
                }
            }
            before_level.id
        }
        StudioCommand::GridCreated { grid } => {
            w.grids.retain(|g| g.id != grid.id);
            grid.id
        }
        StudioCommand::RoomsDetected { added_elements, added_phases, added_meta, added_room_geom, added_tags } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            let tag_ids: BTreeSet<u32> = added_tags.iter().map(|t| t.id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            w.annotation_tags.retain(|t| !tag_ids.contains(&t.id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            for (el_id, _) in added_room_geom {
                cat.room_geometry.remove(el_id);
            }
            added_elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::WallJoinsTrimmed { before, .. } => {
            for (el_id, old_bbox) in before {
                if let Some(el) = w.elements.iter_mut().find(|e| e.id == *el_id) {
                    el.bbox = *old_bbox;
                }
            }
            before.first().map_or(0, |(id, _)| *id)
        }
        StudioCommand::CurtainWallCreated { record, added_elements, added_symbol_names, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbol_names.iter().map(|s| s.symbol_id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.symbol_names.retain(|s| !sym_ids.contains(&s.symbol_id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.curtain_walls.remove(&record.id);
            record.mullion_ids.first().copied().unwrap_or(0)
        }
        StudioCommand::StairCreated { record, added_elements, added_symbol_names, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbol_names.iter().map(|s| s.symbol_id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.symbol_names.retain(|s| !sym_ids.contains(&s.symbol_id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.stairs.remove(&record.id);
            record.stair_element_id
        }
        StudioCommand::FramingBayCreated { record, added_elements, added_symbol_names, added_level_refs, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbol_names.iter().map(|s| s.symbol_id).collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.symbol_names.retain(|s| !sym_ids.contains(&s.symbol_id));
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.framing_bays.remove(&record.id);
            record.column_ids.first().copied().unwrap_or(0)
        }
        StudioCommand::RoofCreated {
            record,
            added_elements,
            added_sketch_lines,
            added_class_tag_overrides,
            added_level_refs,
            added_type_refs,
            added_roof_predefined_type,
            added_phases,
            added_meta,
        } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sk_ids: BTreeSet<u32> = added_sketch_lines.iter().map(|s| s.id).collect();
            let cto_set: BTreeSet<(u32, u16)> = added_class_tag_overrides.iter().copied().collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let tref_set: BTreeSet<(u32, u32)> = added_type_refs.iter().copied().collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.sketch_lines.retain(|s| !sk_ids.contains(&s.id));
            w.class_tag_overrides.retain(|c| !cto_set.contains(c));
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.required_type_refs.retain(|tr| !tref_set.contains(tr));
            w.roof_predefined_types.remove(&added_roof_predefined_type.0);
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.roofs.remove(&record.id);
            record.roof_element_id
        }
        StudioCommand::MepRunCreated { record, added_elements, added_level_refs, added_ducts, added_pipes, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let duct_ids: BTreeSet<u32> = added_ducts.iter().map(|d| d.id).collect();
            let pipe_ids: BTreeSet<u32> = added_pipes.iter().map(|p| p.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.ducts.retain(|d| !duct_ids.contains(&d.id));
            w.pipes.retain(|p| !pipe_ids.contains(&p.id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.mep_runs.remove(&record.id);
            record.segments.first().map(|(id, _)| *id).unwrap_or(0)
        }
        StudioCommand::SheetCreated { record, added_elements, added_symbols, added_views, added_sheets, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbols.iter().map(|s| s.symbol_id).collect();
            let view_ids: BTreeSet<u32> = added_views.iter().map(|v| v.id).collect();
            let sheet_ids: BTreeSet<u32> = added_sheets.iter().map(|s| s.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|e| !el_ids.contains(&e.id));
            w.symbol_names.retain(|s| !sym_ids.contains(&s.symbol_id));
            w.views.retain(|v| !view_ids.contains(&v.id));
            w.sheets.retain(|s| !sheet_ids.contains(&s.id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            for (el_id, _) in added_meta {
                cat.element_meta.remove(el_id);
            }
            cat.sheets.remove(&record.id);
            record.sheet_element_id
        }
        StudioCommand::RebarCageCreated { record, added_bar_types, added_rebars, added_phases } => {
            let bt_ids: BTreeSet<u32> = added_bar_types.iter().map(|bt| bt.id).collect();
            let rb_ids: BTreeSet<u32> = added_rebars.iter().map(|r| r.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.rebars.retain(|r| !rb_ids.contains(&r.id));
            w.rebar_bar_types.retain(|bt| !bt_ids.contains(&bt.id));
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            cat.rebar_cages.remove(&record.id);
            record.items.first().map(|it| it.rebar_id).unwrap_or(0)
        }
        StudioCommand::ToposurfaceCreated { record, spec, added_phase } => {
            w.toposurfaces.retain(|t| t.id != spec.id);
            w.element_phases.retain(|p| p.element_id != added_phase.element_id);
            cat.toposurfaces.remove(&record.id);
            spec.id
        }
        StudioCommand::BuildingPadCreated { record, spec, added_phase } => {
            w.building_pads.retain(|p| p.id != spec.id);
            w.element_phases.retain(|p| p.element_id != added_phase.element_id);
            cat.building_pads.remove(&record.id);
            spec.id
        }
        StudioCommand::ScheduleTask4DCreated { record, spec } => {
            w.schedule_tasks_4d.retain(|t| t.id != spec.id);
            cat.schedule_tasks_4d.remove(&record.id);
            spec.id
        }
        StudioCommand::CostRateCreated { record, spec } => {
            w.cost_rates.retain(|c| c.id != spec.id);
            cat.cost_rates.remove(&record.id);
            spec.id
        }
        StudioCommand::EnergySpaceCreated { record, spec } => {
            w.energy_spaces.retain(|s| s.id != spec.id);
            cat.energy_spaces.remove(&record.id);
            spec.id
        }
        StudioCommand::HvacZoneCreated { record, spec } => {
            w.hvac_zones.retain(|z| z.id != spec.id);
            cat.hvac_zones.remove(&record.id);
            spec.id
        }
        StudioCommand::PointCloudCreated { record, spec } => {
            w.point_clouds.retain(|p| p.id != spec.id);
            cat.point_clouds.remove(&record.id);
            spec.id
        }
        StudioCommand::FabricationSpoolCreated { record, spec } => {
            w.fabrication_spools.retain(|s| s.id != spec.id);
            cat.fabrication_spools.remove(&record.id);
            spec.id
        }
        StudioCommand::CoordinationViewCreated { record, spec } => {
            w.coordination_views.retain(|c| c.id != spec.id);
            cat.coordination_views.remove(&record.id);
            spec.id
        }
        StudioCommand::DesignOptionCreated { set_record, set_spec, option_record, option_spec, assignments } => {
            for a in assignments {
                w.element_design_options.retain(|x| !(x.element_id == a.element_id && x.design_option_id == a.design_option_id));
            }
            w.design_options.retain(|o| o.id != option_spec.id);
            cat.design_options.remove(&option_record.id);
            if let Some(s) = set_spec {
                w.design_option_sets.retain(|x| x.id != s.id);
            }
            if let Some(sr) = set_record {
                cat.design_option_sets.remove(&sr.id);
            }
            option_spec.id
        }
        StudioCommand::RevisionCreated { record, spec, clouds } => {
            let cids: std::collections::BTreeSet<u32> = clouds.iter().map(|c| c.id).collect();
            w.revision_clouds.retain(|c| !cids.contains(&c.id));
            w.revisions.retain(|r| r.id != spec.id);
            cat.revisions.remove(&record.id);
            spec.id
        }
        StudioCommand::BulkParameterEdited { items } => {
            for item in items.iter().rev() {
                if let Some(ref prev) = item.previous {
                    if let Some(slot) = w
                        .parameters
                        .iter_mut()
                        .find(|p| p.element_id == item.element_id && p.name.eq_ignore_ascii_case(&item.parameter_name))
                    {
                        *slot = prev.clone();
                    } else {
                        w.add_parameter(prev.clone());
                    }
                } else {
                    w.parameters.retain(|p| !(p.element_id == item.element_id && p.name.eq_ignore_ascii_case(&item.parameter_name)));
                }
            }
            items.first().map_or(0, |i| i.element_id)
        }
        StudioCommand::AreaCreated { scheme_spec, area_spec } => {
            w.areas.retain(|a| a.id != area_spec.id);
            if let Some(ss) = scheme_spec {
                w.area_schemes.retain(|s| s.id != ss.id);
            }
            area_spec.id
        }
        StudioCommand::AssemblyCreated { spec, .. } => {
            w.assemblies.retain(|a| a.id != spec.id);
            spec.id
        }
        StudioCommand::WallLayoutCreated { elements, .. } => {
            let ids: BTreeSet<u32> = elements.iter().map(|e| e.id).collect();
            w.elements.retain(|e| !ids.contains(&e.id));
            for id in &ids {
                cat.element_meta.remove(id);
            }
            elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::KeynoteCreated { entry_spec, tag_spec, .. } => {
            w.keynote_tags.retain(|t| t.id != tag_spec.id);
            if let Some(es) = entry_spec
                && !w.keynote_tags.iter().any(|t| t.keynote_key == es.key)
            {
                w.keynote_entries.retain(|e| e.key != es.key);
            }
            tag_spec.id
        }
        StudioCommand::SteelConnectionCreated { spec } => {
            w.structural_connections.retain(|c| c.id != spec.id);
            spec.id
        }
        StudioCommand::CustomScheduleCreated { spec } => {
            w.schedules.retain(|s| s.id != spec.id);
            spec.id
        }
        StudioCommand::ViewTemplateCreated { spec } => {
            w.view_templates.retain(|vt| vt.id != spec.id);
            spec.id
        }
        StudioCommand::CoordinatesUpdated { before, after } => {
            w.project_coordinates = before.clone();
            after.project_base_point_id
        }
        StudioCommand::RvtLinkCreated { spec } => {
            w.rvt_links.retain(|l| l.id != spec.id);
            spec.id
        }
        StudioCommand::ViewFilterCreated { spec, attached_template_id } => {
            w.view_filters.retain(|vf| vf.id != spec.id);
            if let Some(tid) = attached_template_id
                && let Some(vt) = w.view_templates.iter_mut().find(|v| v.id == *tid)
            {
                vt.filter_ids.retain(|fid| *fid != spec.id);
            }
            spec.id
        }
        StudioCommand::ColorFillSchemeCreated { spec } => {
            w.color_fill_schemes.retain(|c| c.id != spec.id);
            spec.id
        }
        StudioCommand::ModelGroupCreated { group_type, instances } => {
            let inst_ids: BTreeSet<u32> = instances.iter().map(|i| i.id).collect();
            w.model_group_instances.retain(|i| !inst_ids.contains(&i.id));
            if let Some(gt) = group_type {
                w.model_group_types.retain(|t| t.id != gt.id);
                gt.id
            } else {
                instances.first().map_or(0, |i| i.id)
            }
        }
        StudioCommand::FilledRegionCreated { spec } => {
            w.filled_regions.retain(|fr| fr.id != spec.id);
            spec.id
        }
        StudioCommand::DetailLineCreated { spec } => {
            w.detail_lines.retain(|dl| dl.id != spec.id);
            spec.id
        }
        StudioCommand::AnalyticalNodeCreated { spec } => {
            w.analytical_nodes.retain(|n| n.id != spec.id);
            spec.id
        }
        StudioCommand::AnalyticalMemberCreated { spec } => {
            w.analytical_members.retain(|m| m.id != spec.id);
            spec.id
        }
        StudioCommand::LoadCaseCreated { spec } => {
            w.load_cases.retain(|lc| lc.id != spec.id);
            spec.id
        }
        StudioCommand::StructuralLoadCreated { spec } => {
            w.structural_loads.retain(|sl| sl.id != spec.id);
            spec.id
        }
        StudioCommand::ElectricalCircuitCreated { spec } => {
            w.electrical_circuit_loads.retain(|ec| ec.id != spec.id);
            spec.id
        }
        StudioCommand::FamilyFormulaCreated { spec } => {
            w.family_formulas.retain(|f| f.parameter_name != spec.parameter_name);
            0
        }
        StudioCommand::FamilyConstraintCreated { spec } => {
            w.family_constraints.retain(|c| c.id != spec.id);
            spec.id
        }
        StudioCommand::DetailComponentCreated { spec } => {
            w.detail_components.retain(|d| d.id != spec.id);
            spec.id
        }
        StudioCommand::TitleBlockCreated { spec } => {
            w.title_blocks.retain(|t| t.id != spec.id);
            spec.id
        }
        StudioCommand::ScopeBoxCreated { spec } => {
            cat.scope_boxes.remove(&spec.id);
            spec.id
        }
        StudioCommand::SharedParameterDefCreated { def } => {
            cat.shared_parameter_defs.remove(&def.id);
            def.id
        }
        StudioCommand::SharedParameterValueSet { parameter_id, element_id, previous, .. } => {
            if let Some(prev) = previous {
                cat.shared_parameter_values.insert((*parameter_id, *element_id), prev.clone());
            } else {
                cat.shared_parameter_values.remove(&(*parameter_id, *element_id));
            }
            *element_id
        }
        StudioCommand::ProjectInfoUpdated { before, .. } => {
            cat.project_info = before.clone();
            0
        }
        StudioCommand::LinkedModelCreated { spec } => {
            cat.linked_models.remove(&spec.id);
            spec.id
        }
        StudioCommand::PhaseFilterCreated { spec } => {
            cat.phase_filters.remove(&spec.id);
            spec.id
        }
        StudioCommand::ElementPhaseAssigned { element_id, before, .. } => {
            if let Some(prev) = before {
                cat.element_phases.insert(*element_id, prev.clone());
            } else {
                cat.element_phases.remove(element_id);
            }
            *element_id
        }
        StudioCommand::FillPatternCreated { spec } => {
            cat.fill_patterns.remove(&spec.id);
            spec.id
        }
        StudioCommand::MaterialCreated { spec } => {
            cat.materials.remove(&spec.id);
            spec.id
        }
        StudioCommand::ElementMaterialAssigned { element_id, previous, .. } => {
            if let Some(prev) = previous {
                cat.element_materials.insert(*element_id, *prev);
            } else {
                cat.element_materials.remove(element_id);
            }
            *element_id
        }
        StudioCommand::ModelWarningStatusSet { warning_key, before, .. } => {
            if let Some(prev) = before {
                cat.warning_resolutions.insert(warning_key.clone(), prev.clone());
            } else {
                cat.warning_resolutions.remove(warning_key);
            }
            0
        }
    }
}

fn apply_command_forward(w: &mut RvtWriter, cat: &mut StudioCatalog, cmd: &StudioCommand) -> u32 {
    match cmd {
        StudioCommand::Created { element, phase, meta } => {
            w.elements.retain(|e| e.id != element.id);
            w.elements.push(element.clone());
            if let Some(ep) = phase {
                w.element_phases.retain(|x| x.element_id != ep.element_id);
                w.element_phases.push(*ep);
            }
            if let Some(m) = meta {
                cat.element_meta.insert(element.id, m.clone());
            }
            element.id
        }
        StudioCommand::Updated { after, before_yaw, after_yaw, .. } => {
            if let Some(existing) = w.elements.iter_mut().find(|e| e.id == after.id) {
                *existing = after.clone();
            } else {
                w.elements.push(after.clone());
            }
            if before_yaw != after_yaw {
                if let Some(entry) = cat.element_meta.get_mut(&after.id) {
                    entry.yaw_rad = *after_yaw;
                } else if let Some(y) = after_yaw {
                    cat.element_meta.insert(
                        after.id,
                        StudioElementMetadata {
                            type_id: None,
                            mark: default_mark_for_element(after.category, after.id),
                            level_name: "Level 1".to_string(),
                            comments: String::new(),
                            unit_cost_override_usd: None,
                            yaw_rad: Some(*y),
                            host_wall_id: None,
                        },
                    );
                }
            }
            after.id
        }
        StudioCommand::BatchUpdated { changes } => {
            for (_, after) in changes {
                if let Some(existing) = w.elements.iter_mut().find(|e| e.id == after.id) {
                    *existing = after.clone();
                } else {
                    w.elements.push(after.clone());
                }
            }
            changes.first().map_or(0, |(_, a)| a.id)
        }
        StudioCommand::Deleted { element, .. } => {
            w.elements.retain(|e| e.id != element.id);
            w.element_phases.retain(|ep| ep.element_id != element.id);
            cat.element_meta.remove(&element.id);
            element.id
        }
        StudioCommand::Imported { replaced_elements, added_elements, added_phases, .. } => {
            let replaced_ids: BTreeSet<u32> = replaced_elements.iter().map(|e| e.id).collect();
            w.elements.retain(|e| !replaced_ids.contains(&e.id));
            w.element_phases.retain(|ep| !replaced_ids.contains(&ep.element_id));
            for id in &replaced_ids {
                cat.element_meta.remove(id);
            }
            for e in added_elements {
                w.elements.retain(|x| x.id != e.id);
                w.elements.push(e.clone());
            }
            for ep in added_phases {
                w.element_phases.retain(|x| x.element_id != ep.element_id);
                w.element_phases.push(*ep);
            }
            added_elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::LevelCreated { level } => {
            w.levels.retain(|l| l.id != level.id);
            w.levels.push(level.clone());
            level.id
        }
        StudioCommand::LevelUpdated { after_level, element_changes, meta_level_name_changes, .. } => {
            if let Some(existing) = w.levels.iter_mut().find(|l| l.id == after_level.id) {
                *existing = after_level.clone();
            } else {
                w.levels.push(after_level.clone());
            }
            for (_, after) in element_changes {
                if let Some(existing) = w.elements.iter_mut().find(|e| e.id == after.id) {
                    *existing = after.clone();
                } else {
                    w.elements.push(after.clone());
                }
            }
            for (el_id, _, _, new_name) in meta_level_name_changes {
                if let Some(meta) = cat.element_meta.get_mut(el_id) {
                    meta.level_name = new_name.clone();
                }
            }
            after_level.id
        }
        StudioCommand::GridCreated { grid } => {
            w.grids.retain(|g| g.id != grid.id);
            w.grids.push(grid.clone());
            grid.id
        }
        StudioCommand::RoomsDetected { added_elements, added_phases, added_meta, added_room_geom, added_tags } => {
            for e in added_elements {
                w.elements.retain(|x| x.id != e.id);
                w.elements.push(e.clone());
            }
            for p in added_phases {
                w.element_phases.retain(|x| x.element_id != p.element_id);
                w.element_phases.push(*p);
            }
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            for (el_id, geom) in added_room_geom {
                cat.room_geometry.insert(*el_id, geom.clone());
            }
            for t in added_tags {
                w.annotation_tags.retain(|x| x.id != t.id);
                w.annotation_tags.push(t.clone());
            }
            added_elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::WallJoinsTrimmed { after, .. } => {
            for (el_id, new_bbox) in after {
                if let Some(el) = w.elements.iter_mut().find(|e| e.id == *el_id) {
                    el.bbox = *new_bbox;
                }
            }
            after.first().map_or(0, |(id, _)| *id)
        }
        StudioCommand::CurtainWallCreated { record, added_elements, added_symbol_names, added_phases, added_meta } => {
            for e in added_elements {
                w.elements.retain(|x| x.id != e.id);
                w.elements.push(e.clone());
            }
            for s in added_symbol_names {
                w.symbol_names.retain(|x| x.symbol_id != s.symbol_id);
                w.symbol_names.push(s.clone());
            }
            for p in added_phases {
                w.element_phases.retain(|x| x.element_id != p.element_id);
                w.element_phases.push(*p);
            }
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.curtain_walls.insert(record.id, record.clone());
            record.mullion_ids.first().copied().unwrap_or(0)
        }
        StudioCommand::StairCreated { record, added_elements, added_symbol_names, added_phases, added_meta } => {
            for e in added_elements {
                w.elements.retain(|x| x.id != e.id);
                w.elements.push(e.clone());
            }
            for s in added_symbol_names {
                w.symbol_names.retain(|x| x.symbol_id != s.symbol_id);
                w.symbol_names.push(s.clone());
            }
            for p in added_phases {
                w.element_phases.retain(|x| x.element_id != p.element_id);
                w.element_phases.push(*p);
            }
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.stairs.insert(record.id, record.clone());
            record.stair_element_id
        }
        StudioCommand::FramingBayCreated { record, added_elements, added_symbol_names, added_level_refs, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbol_names.iter().map(|s| s.symbol_id).collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|x| !el_ids.contains(&x.id));
            w.elements.extend(added_elements.iter().cloned());
            w.symbol_names.retain(|x| !sym_ids.contains(&x.symbol_id));
            w.symbol_names.extend(added_symbol_names.iter().cloned());
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.required_level_refs.extend(added_level_refs.iter().copied());
            w.element_phases.retain(|x| !ph_ids.contains(&x.element_id));
            w.element_phases.extend(added_phases.iter().copied());
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.framing_bays.insert(record.id, record.clone());
            record.column_ids.first().copied().unwrap_or(0)
        }
        StudioCommand::RoofCreated {
            record,
            added_elements,
            added_sketch_lines,
            added_class_tag_overrides,
            added_level_refs,
            added_type_refs,
            added_roof_predefined_type,
            added_phases,
            added_meta,
        } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sk_ids: BTreeSet<u32> = added_sketch_lines.iter().map(|s| s.id).collect();
            let cto_set: BTreeSet<(u32, u16)> = added_class_tag_overrides.iter().copied().collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let tref_set: BTreeSet<(u32, u32)> = added_type_refs.iter().copied().collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|x| !el_ids.contains(&x.id));
            w.elements.extend(added_elements.iter().cloned());
            w.sketch_lines.retain(|x| !sk_ids.contains(&x.id));
            w.sketch_lines.extend(added_sketch_lines.iter().cloned());
            w.class_tag_overrides.retain(|c| !cto_set.contains(c));
            w.class_tag_overrides.extend(added_class_tag_overrides.iter().copied());
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.required_level_refs.extend(added_level_refs.iter().copied());
            w.required_type_refs.retain(|tr| !tref_set.contains(tr));
            w.required_type_refs.extend(added_type_refs.iter().copied());
            w.roof_predefined_types.insert(added_roof_predefined_type.0, added_roof_predefined_type.1.clone());
            w.element_phases.retain(|x| !ph_ids.contains(&x.element_id));
            w.element_phases.extend(added_phases.iter().copied());
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.roofs.insert(record.id, record.clone());
            record.roof_element_id
        }
        StudioCommand::MepRunCreated { record, added_elements, added_level_refs, added_ducts, added_pipes, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let lref_set: BTreeSet<(u32, u32)> = added_level_refs.iter().copied().collect();
            let duct_ids: BTreeSet<u32> = added_ducts.iter().map(|d| d.id).collect();
            let pipe_ids: BTreeSet<u32> = added_pipes.iter().map(|p| p.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|x| !el_ids.contains(&x.id));
            w.elements.extend(added_elements.iter().cloned());
            w.required_level_refs.retain(|lr| !lref_set.contains(lr));
            w.required_level_refs.extend(added_level_refs.iter().copied());
            w.ducts.retain(|d| !duct_ids.contains(&d.id));
            w.ducts.extend(added_ducts.iter().cloned());
            w.pipes.retain(|p| !pipe_ids.contains(&p.id));
            w.pipes.extend(added_pipes.iter().cloned());
            w.element_phases.retain(|x| !ph_ids.contains(&x.element_id));
            w.element_phases.extend(added_phases.iter().copied());
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.mep_runs.insert(record.id, record.clone());
            record.segments.first().map(|(id, _)| *id).unwrap_or(0)
        }
        StudioCommand::SheetCreated { record, added_elements, added_symbols, added_views, added_sheets, added_phases, added_meta } => {
            let el_ids: BTreeSet<u32> = added_elements.iter().map(|e| e.id).collect();
            let sym_ids: BTreeSet<u32> = added_symbols.iter().map(|s| s.symbol_id).collect();
            let view_ids: BTreeSet<u32> = added_views.iter().map(|v| v.id).collect();
            let sheet_ids: BTreeSet<u32> = added_sheets.iter().map(|s| s.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.elements.retain(|x| !el_ids.contains(&x.id));
            w.elements.extend(added_elements.iter().cloned());
            w.symbol_names.retain(|s| !sym_ids.contains(&s.symbol_id));
            w.symbol_names.extend(added_symbols.iter().cloned());
            w.views.retain(|v| !view_ids.contains(&v.id));
            w.views.extend(added_views.iter().cloned());
            w.sheets.retain(|s| !sheet_ids.contains(&s.id));
            w.sheets.extend(added_sheets.iter().cloned());
            w.element_phases.retain(|x| !ph_ids.contains(&x.element_id));
            w.element_phases.extend(added_phases.iter().copied());
            for (el_id, meta) in added_meta {
                cat.element_meta.insert(*el_id, meta.clone());
            }
            cat.sheets.insert(record.id, record.clone());
            record.sheet_element_id
        }
        StudioCommand::RebarCageCreated { record, added_bar_types, added_rebars, added_phases } => {
            let bt_ids: BTreeSet<u32> = added_bar_types.iter().map(|bt| bt.id).collect();
            let rb_ids: BTreeSet<u32> = added_rebars.iter().map(|r| r.id).collect();
            let ph_ids: BTreeSet<u32> = added_phases.iter().map(|p| p.element_id).collect();
            w.rebar_bar_types.retain(|bt| !bt_ids.contains(&bt.id));
            w.rebar_bar_types.extend(added_bar_types.iter().cloned());
            w.rebars.retain(|r| !rb_ids.contains(&r.id));
            w.rebars.extend(added_rebars.iter().cloned());
            w.element_phases.retain(|p| !ph_ids.contains(&p.element_id));
            w.element_phases.extend(added_phases.iter().copied());
            cat.rebar_cages.insert(record.id, record.clone());
            record.items.first().map(|it| it.rebar_id).unwrap_or(0)
        }
        StudioCommand::ToposurfaceCreated { record, spec, added_phase } => {
            w.toposurfaces.retain(|t| t.id != spec.id);
            w.toposurfaces.push(spec.clone());
            w.element_phases.retain(|p| p.element_id != added_phase.element_id);
            w.element_phases.push(*added_phase);
            cat.toposurfaces.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::BuildingPadCreated { record, spec, added_phase } => {
            w.building_pads.retain(|p| p.id != spec.id);
            w.building_pads.push(spec.clone());
            w.element_phases.retain(|p| p.element_id != added_phase.element_id);
            w.element_phases.push(*added_phase);
            cat.building_pads.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::ScheduleTask4DCreated { record, spec } => {
            w.schedule_tasks_4d.retain(|t| t.id != spec.id);
            w.schedule_tasks_4d.push(spec.clone());
            cat.schedule_tasks_4d.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::CostRateCreated { record, spec } => {
            w.cost_rates.retain(|c| c.id != spec.id);
            w.cost_rates.push(spec.clone());
            cat.cost_rates.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::EnergySpaceCreated { record, spec } => {
            w.energy_spaces.retain(|s| s.id != spec.id);
            w.energy_spaces.push(spec.clone());
            cat.energy_spaces.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::HvacZoneCreated { record, spec } => {
            w.hvac_zones.retain(|z| z.id != spec.id);
            w.hvac_zones.push(spec.clone());
            cat.hvac_zones.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::PointCloudCreated { record, spec } => {
            w.point_clouds.retain(|p| p.id != spec.id);
            w.point_clouds.push(spec.clone());
            cat.point_clouds.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::FabricationSpoolCreated { record, spec } => {
            w.fabrication_spools.retain(|s| s.id != spec.id);
            w.fabrication_spools.push(spec.clone());
            cat.fabrication_spools.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::CoordinationViewCreated { record, spec } => {
            w.coordination_views.retain(|c| c.id != spec.id);
            w.coordination_views.push(spec.clone());
            cat.coordination_views.insert(record.id, record.clone());
            spec.id
        }
        StudioCommand::DesignOptionCreated { set_record, set_spec, option_record, option_spec, assignments } => {
            if let Some(s) = set_spec {
                w.design_option_sets.retain(|x| x.id != s.id);
                w.design_option_sets.push(s.clone());
            }
            if let Some(sr) = set_record {
                cat.design_option_sets.insert(sr.id, sr.clone());
            }
            w.design_options.retain(|o| o.id != option_spec.id);
            w.design_options.push(option_spec.clone());
            cat.design_options.insert(option_record.id, option_record.clone());
            for a in assignments {
                w.element_design_options.retain(|x| !(x.element_id == a.element_id && x.design_option_id == a.design_option_id));
                w.element_design_options.push(*a);
            }
            option_spec.id
        }
        StudioCommand::RevisionCreated { record, spec, clouds } => {
            w.revisions.retain(|r| r.id != spec.id);
            w.revisions.push(spec.clone());
            cat.revisions.insert(record.id, record.clone());
            for c in clouds {
                w.revision_clouds.retain(|x| x.id != c.id);
                w.revision_clouds.push(c.clone());
            }
            spec.id
        }
        StudioCommand::BulkParameterEdited { items } => {
            for item in items {
                if let Some(slot) =
                    w.parameters.iter_mut().find(|p| p.element_id == item.element_id && p.name.eq_ignore_ascii_case(&item.parameter_name))
                {
                    *slot = item.next.clone();
                } else {
                    w.add_parameter(item.next.clone());
                }
            }
            items.first().map_or(0, |i| i.element_id)
        }
        StudioCommand::AreaCreated { scheme_spec, area_spec } => {
            if let Some(ss) = scheme_spec {
                w.area_schemes.retain(|s| s.id != ss.id);
                w.area_schemes.push(ss.clone());
            }
            w.areas.retain(|a| a.id != area_spec.id);
            w.areas.push(area_spec.clone());
            area_spec.id
        }
        StudioCommand::AssemblyCreated { spec, .. } => {
            w.assemblies.retain(|a| a.id != spec.id);
            w.assemblies.push(spec.clone());
            spec.id
        }
        StudioCommand::WallLayoutCreated { elements, metas, .. } => {
            let ids: BTreeSet<u32> = elements.iter().map(|e| e.id).collect();
            w.elements.retain(|e| !ids.contains(&e.id));
            for e in elements {
                w.elements.push(e.clone());
            }
            for (id, m) in metas {
                cat.element_meta.insert(*id, m.clone());
            }
            elements.first().map_or(0, |e| e.id)
        }
        StudioCommand::KeynoteCreated { entry_spec, tag_spec, .. } => {
            if let Some(es) = entry_spec {
                w.keynote_entries.retain(|e| e.key != es.key);
                w.keynote_entries.push(es.clone());
            }
            w.keynote_tags.retain(|t| t.id != tag_spec.id);
            w.keynote_tags.push(tag_spec.clone());
            tag_spec.id
        }
        StudioCommand::SteelConnectionCreated { spec } => {
            w.structural_connections.retain(|c| c.id != spec.id);
            w.structural_connections.push(spec.clone());
            spec.id
        }
        StudioCommand::CustomScheduleCreated { spec } => {
            w.schedules.retain(|s| s.id != spec.id);
            w.schedules.push(spec.clone());
            spec.id
        }
        StudioCommand::ViewTemplateCreated { spec } => {
            w.view_templates.retain(|vt| vt.id != spec.id);
            w.view_templates.push(spec.clone());
            spec.id
        }
        StudioCommand::CoordinatesUpdated { after, .. } => {
            w.project_coordinates = Some(after.clone());
            after.project_base_point_id
        }
        StudioCommand::RvtLinkCreated { spec } => {
            w.rvt_links.retain(|l| l.id != spec.id);
            w.rvt_links.push(spec.clone());
            spec.id
        }
        StudioCommand::ViewFilterCreated { spec, attached_template_id } => {
            w.view_filters.retain(|vf| vf.id != spec.id);
            w.view_filters.push(spec.clone());
            if let Some(tid) = attached_template_id
                && let Some(vt) = w.view_templates.iter_mut().find(|v| v.id == *tid)
                && !vt.filter_ids.contains(&spec.id)
            {
                vt.filter_ids.push(spec.id);
            }
            spec.id
        }
        StudioCommand::ColorFillSchemeCreated { spec } => {
            w.color_fill_schemes.retain(|c| c.id != spec.id);
            w.color_fill_schemes.push(spec.clone());
            spec.id
        }
        StudioCommand::ModelGroupCreated { group_type, instances } => {
            if let Some(gt) = group_type {
                w.model_group_types.retain(|t| t.id != gt.id);
                w.model_group_types.push(gt.clone());
            }
            for inst in instances {
                w.model_group_instances.retain(|i| i.id != inst.id);
                w.model_group_instances.push(inst.clone());
            }
            group_type.as_ref().map(|g| g.id).or_else(|| instances.first().map(|i| i.id)).unwrap_or(0)
        }
        StudioCommand::FilledRegionCreated { spec } => {
            w.filled_regions.retain(|fr| fr.id != spec.id);
            w.filled_regions.push(spec.clone());
            spec.id
        }
        StudioCommand::DetailLineCreated { spec } => {
            w.detail_lines.retain(|dl| dl.id != spec.id);
            w.detail_lines.push(spec.clone());
            spec.id
        }
        StudioCommand::AnalyticalNodeCreated { spec } => {
            w.analytical_nodes.retain(|n| n.id != spec.id);
            w.analytical_nodes.push(spec.clone());
            spec.id
        }
        StudioCommand::AnalyticalMemberCreated { spec } => {
            w.analytical_members.retain(|m| m.id != spec.id);
            w.analytical_members.push(spec.clone());
            spec.id
        }
        StudioCommand::LoadCaseCreated { spec } => {
            w.load_cases.retain(|lc| lc.id != spec.id);
            w.load_cases.push(spec.clone());
            spec.id
        }
        StudioCommand::StructuralLoadCreated { spec } => {
            w.structural_loads.retain(|sl| sl.id != spec.id);
            w.structural_loads.push(spec.clone());
            spec.id
        }
        StudioCommand::ElectricalCircuitCreated { spec } => {
            w.electrical_circuit_loads.retain(|ec| ec.id != spec.id);
            w.electrical_circuit_loads.push(spec.clone());
            spec.id
        }
        StudioCommand::FamilyFormulaCreated { spec } => {
            w.family_formulas.retain(|f| f.parameter_name != spec.parameter_name);
            w.family_formulas.push(spec.clone());
            0
        }
        StudioCommand::FamilyConstraintCreated { spec } => {
            w.family_constraints.retain(|c| c.id != spec.id);
            w.family_constraints.push(spec.clone());
            spec.id
        }
        StudioCommand::DetailComponentCreated { spec } => {
            w.detail_components.retain(|d| d.id != spec.id);
            w.detail_components.push(spec.clone());
            spec.id
        }
        StudioCommand::TitleBlockCreated { spec } => {
            w.title_blocks.retain(|t| t.id != spec.id);
            w.title_blocks.push(spec.clone());
            spec.id
        }
        StudioCommand::ScopeBoxCreated { spec } => {
            cat.scope_boxes.insert(spec.id, spec.clone());
            spec.id
        }
        StudioCommand::SharedParameterDefCreated { def } => {
            cat.shared_parameter_defs.insert(def.id, def.clone());
            def.id
        }
        StudioCommand::SharedParameterValueSet { parameter_id, element_id, new_value, .. } => {
            cat.shared_parameter_values.insert((*parameter_id, *element_id), new_value.clone());
            *element_id
        }
        StudioCommand::ProjectInfoUpdated { after, .. } => {
            cat.project_info = after.clone();
            0
        }
        StudioCommand::LinkedModelCreated { spec } => {
            cat.linked_models.insert(spec.id, spec.clone());
            spec.id
        }
        StudioCommand::PhaseFilterCreated { spec } => {
            cat.phase_filters.insert(spec.id, spec.clone());
            spec.id
        }
        StudioCommand::ElementPhaseAssigned { element_id, after, .. } => {
            cat.element_phases.insert(*element_id, after.clone());
            *element_id
        }
        StudioCommand::FillPatternCreated { spec } => {
            cat.fill_patterns.insert(spec.id, spec.clone());
            spec.id
        }
        StudioCommand::MaterialCreated { spec } => {
            cat.materials.insert(spec.id, spec.clone());
            spec.id
        }
        StudioCommand::ElementMaterialAssigned { element_id, new_material_id, .. } => {
            cat.element_materials.insert(*element_id, *new_material_id);
            *element_id
        }
        StudioCommand::ModelWarningStatusSet { warning_key, after, .. } => {
            cat.warning_resolutions.insert(warning_key.clone(), after.clone());
            0
        }
    }
}

async fn undo_studio_action(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<UndoRedoResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(undo_studio_action_inner(&state, &principal.user)?))
}

pub(crate) fn undo_studio_action_inner(state: &StudioState, actor: &str) -> Result<UndoRedoResponse, (StatusCode, String)> {
    // Check workset leases outside write locks (synchronous SQLite).
    let expected_worksets = {
        let hist_ro = state.history.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        hist_ro.undo_stack.back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to undo".to_string()))?.touched_worksets()
    };
    for ws in &expected_worksets {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let actual_worksets = hist.undo_stack.back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to undo".to_string()))?.touched_worksets();
    if actual_worksets != expected_worksets {
        return Err((StatusCode::CONFLICT, "undo stack changed concurrently; retry undo".to_string()));
    }
    let cmd = hist.undo_stack.pop_back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to undo".to_string()))?;
    let element_id = apply_command_inverse(&mut w, &mut cat, &cmd);
    if hist.redo_stack.len() >= MAX_UNDO_HISTORY {
        hist.redo_stack.pop_front();
    }
    hist.redo_stack.push_back(cmd);
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    let scene_element_count = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).count();
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("scene_changed", actor, Some(element_id), Some("undo".to_string()));
    Ok(UndoRedoResponse { action: "undo".to_string(), element_id, undo_depth, redo_depth, scene_element_count })
}

async fn redo_studio_action(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<UndoRedoResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(redo_studio_action_inner(&state, &principal.user)?))
}

pub(crate) fn redo_studio_action_inner(state: &StudioState, actor: &str) -> Result<UndoRedoResponse, (StatusCode, String)> {
    // Check workset leases outside write locks (synchronous SQLite).
    let expected_worksets = {
        let hist_ro = state.history.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        hist_ro.redo_stack.back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to redo".to_string()))?.touched_worksets()
    };
    for ws in &expected_worksets {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let actual_worksets = hist.redo_stack.back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to redo".to_string()))?.touched_worksets();
    if actual_worksets != expected_worksets {
        return Err((StatusCode::CONFLICT, "redo stack changed concurrently; retry redo".to_string()));
    }
    let cmd = hist.redo_stack.pop_back().ok_or_else(|| (StatusCode::CONFLICT, "nothing to redo".to_string()))?;
    let element_id = apply_command_forward(&mut w, &mut cat, &cmd);
    if hist.undo_stack.len() >= MAX_UNDO_HISTORY {
        hist.undo_stack.pop_front();
    }
    hist.undo_stack.push_back(cmd);
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    let scene_element_count = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).count();
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("scene_changed", actor, Some(element_id), Some("redo".to_string()));
    Ok(UndoRedoResponse { action: "redo".to_string(), element_id, undo_depth, redo_depth, scene_element_count })
}

async fn get_section_box(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<StudioSectionBox>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let sb = state.section_box.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?.clone();
    Ok(Json(sb))
}

async fn update_section_box(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StudioSectionBox>,
) -> Result<Json<StudioSectionBox>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    req.validate()?;
    {
        let mut sb = state.section_box.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?;
        *sb = req.clone();
    }
    state.emit_studio_event("section_box_updated", &principal.user, None, Some(format!("enabled={}", req.enabled)));
    Ok(Json(req))
}

#[derive(Debug, Deserialize)]
pub struct StudioPresenceHeartbeatRequest {
    #[serde(default)]
    pub active_workset: Option<String>,
    #[serde(default)]
    pub active_view: Option<String>,
    #[serde(default)]
    pub selected_element_id: Option<u32>,
    #[serde(default)]
    pub cursor_m: Option<[f64; 3]>,
    #[serde(default = "default_studio_presence_ttl_s")]
    pub ttl_s: u64,
}

fn default_studio_presence_ttl_s() -> u64 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCursorEntry {
    pub user: String,
    pub color_hex: String,
    pub active_workset: Option<String>,
    pub active_view: Option<String>,
    pub selected_element_id: Option<u32>,
    pub cursor_m: Option<[f64; 3]>,
    pub expires_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioWorksetLock {
    pub workset: String,
    pub owner: Option<String>,
    pub expires_at_s: Option<u64>,
    pub color_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCollaborationSnapshot {
    #[serde(default)]
    pub current_user: Option<String>,
    pub presence: Vec<StudioCursorEntry>,
    pub workset_locks: Vec<StudioWorksetLock>,
}

pub(crate) fn build_collaboration_snapshot(
    state: &StudioState,
    now: u64,
    current_user: Option<String>,
) -> Result<StudioCollaborationSnapshot, (StatusCode, String)> {
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("project load failed: {e}")))?;

    let overlays = {
        let mut guard = state.cursors.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "cursor lock poisoned".to_string()))?;
        guard.retain(|_, v| v.expires_at_s > now);
        guard.clone()
    };

    let presence = project
        .presence
        .values()
        .filter(|p| p.expires_at_s > now)
        .map(|p| {
            let ov = overlays.get(&p.user);
            StudioCursorEntry {
                color_hex: user_color_hex(&p.user).to_string(),
                user: p.user.clone(),
                active_workset: p.active_workset.clone(),
                active_view: p.active_view.clone(),
                selected_element_id: ov.and_then(|o| o.selected_element_id),
                cursor_m: ov.and_then(|o| o.cursor_m),
                expires_at_s: p.expires_at_s,
            }
        })
        .collect();

    let workset_locks = project
        .worksets
        .iter()
        .map(|(ws_name, ws)| {
            let active_lease = ws.lease.as_ref().filter(|l| l.expires_at_s > now);
            let owner = active_lease.map(|l| l.owner.clone());
            let expires_at_s = active_lease.map(|l| l.expires_at_s);
            let color_hex = owner.as_deref().map(|u| user_color_hex(u).to_string());
            StudioWorksetLock { workset: ws_name.clone(), owner, expires_at_s, color_hex }
        })
        .collect();

    Ok(StudioCollaborationSnapshot { current_user, presence, workset_locks })
}

async fn get_studio_collaboration(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioCollaborationSnapshot>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let snap = build_collaboration_snapshot(&state, unix_now_s(), Some(principal.user))?;
    Ok(Json(snap))
}

async fn post_studio_presence(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StudioPresenceHeartbeatRequest>,
) -> Result<Json<StudioCollaborationSnapshot>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Reviewer)?;
    if !(10..=600).contains(&req.ttl_s) {
        return Err((StatusCode::BAD_REQUEST, "ttl_s must be within 10..=600".to_string()));
    }
    let active_workset = validate_presence_label("active_workset", req.active_workset)?;
    let active_view = validate_presence_label("active_view", req.active_view)?;
    if let Some(c) = req.cursor_m {
        validate_coord("cursor_m.x", c[0])?;
        validate_coord("cursor_m.y", c[1])?;
        validate_coord("cursor_m.z", c[2])?;
    }
    let now = unix_now_s();
    let input = HeartbeatPresenceInput { active_workset: active_workset.clone(), active_view, ttl_s: req.ttl_s };
    state
        .workshare
        .store
        .heartbeat_presence(&state.project_id, &principal.user, input, now)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("presence heartbeat failed: {e}")))?;

    {
        let mut cursors = state.cursors.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "cursor lock poisoned".to_string()))?;
        cursors.retain(|_, v| v.expires_at_s > now);
        if cursors.len() >= MAX_ACTIVE_CURSORS
            && !cursors.contains_key(&principal.user)
            && let Some(oldest_key) = cursors.iter().min_by_key(|(_, v)| v.expires_at_s).map(|(k, _)| k.clone())
        {
            cursors.remove(&oldest_key);
        }
        cursors.insert(
            principal.user.clone(),
            CursorOverlay {
                selected_element_id: req.selected_element_id,
                cursor_m: req.cursor_m,
                expires_at_s: now.saturating_add(req.ttl_s),
            },
        );
    }

    let snap = build_collaboration_snapshot(&state, now, Some(principal.user.clone()))?;
    state.emit_studio_event("presence_updated", &principal.user, req.selected_element_id, active_workset);
    Ok(Json(snap))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioWsTicketResponse {
    pub ticket: String,
    pub expires_in_s: u64,
}

async fn mint_studio_ws_ticket(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioWsTicketResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let mut raw = [0u8; 24];
    SystemRandom::new().fill(&mut raw).map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "csprng unavailable".to_string()))?;
    let mut ticket = String::with_capacity(48);
    for b in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut ticket, "{b:02x}");
    }
    let ticket_hash = sha256_hex(ticket.as_bytes());
    let now = unix_now_s();
    {
        let mut tickets = state.ws_tickets.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "ticket lock poisoned".to_string()))?;
        tickets.retain(|_, v| v.expires_at_s > now);
        let user_count = tickets.values().filter(|v| v.user == principal.user).count();
        if user_count >= MAX_WS_TICKETS_PER_USER
            && let Some(oldest_user_key) =
                tickets.iter().filter(|(_, v)| v.user == principal.user).min_by_key(|(_, v)| v.expires_at_s).map(|(k, _)| k.clone())
        {
            tickets.remove(&oldest_user_key);
        }
        if tickets.len() >= MAX_WS_TICKETS
            && let Some(oldest) = tickets.iter().min_by_key(|(_, v)| v.expires_at_s).map(|(k, _)| k.clone())
        {
            tickets.remove(&oldest);
        }
        tickets.insert(ticket_hash, WsTicketEntry { user: principal.user, expires_at_s: now.saturating_add(WS_TICKET_TTL_S) });
    }
    Ok(Json(StudioWsTicketResponse { ticket, expires_in_s: WS_TICKET_TTL_S }))
}

#[derive(Debug, Deserialize)]
struct StudioWsQuery {
    #[serde(default)]
    ticket: Option<String>,
}

async fn studio_ws_subscribe(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<StudioWsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, (StatusCode, String)> {
    let now = unix_now_s();
    let user = if let Some(ref tok) = q.ticket {
        let tok_hash = sha256_hex(tok.as_bytes());
        let entry = {
            let mut tickets =
                state.ws_tickets.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "ticket lock poisoned".to_string()))?;
            tickets.retain(|_, v| v.expires_at_s > now);
            tickets.remove(&tok_hash)
        };
        let entry = entry.ok_or_else(|| (StatusCode::UNAUTHORIZED, "invalid or expired ws ticket".to_string()))?;
        if entry.expires_at_s <= now {
            return Err((StatusCode::UNAUTHORIZED, "expired ws ticket".to_string()));
        }
        // Re-verify live project membership before upgrade
        let project = state
            .workshare
            .store
            .load_project(&state.project_id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("project load failed: {e}")))?;
        if !project.members.contains_key(&entry.user) {
            return Err((StatusCode::FORBIDDEN, "actor is no longer a project member".to_string()));
        }
        entry.user
    } else {
        require_studio_role(&state, &headers, Role::Viewer)?.user
    };

    let rx = state.studio_events.subscribe();
    Ok(ws.on_upgrade(move |socket| handle_studio_ws(socket, state, user, rx)))
}

async fn handle_studio_ws(socket: WebSocket, state: StudioState, user: String, mut rx: broadcast::Receiver<StudioWsEvent>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rbac_tick = tokio::time::interval(Duration::from_secs(30));
    rbac_tick.tick().await;
    loop {
        tokio::select! {
            ev = rx.recv() => {
                match ev {
                    Ok(event) => {
                        if let Ok(json) = serde_json::to_string(&event)
                            && sender.send(Message::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(dropped)) => {
                        let resync = StudioWsEvent {
                            event_type: "resync_required".to_string(),
                            actor: user.clone(),
                            element_id: None,
                            timestamp_s: unix_now_s(),
                            detail: Some(format!("dropped={dropped}")),
                        };
                        if let Ok(json) = serde_json::to_string(&resync)
                            && sender.send(Message::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = rbac_tick.tick() => {
                let still_member = state
                    .workshare
                    .store
                    .load_project(&state.project_id)
                    .map(|p| p.members.contains_key(&user))
                    .unwrap_or(false);
                if !still_member {
                    let _ = sender.send(Message::Close(None)).await;
                    break;
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(p))) => {
                        if sender.send(Message::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

async fn export_studio_rvt(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bytes = w.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("rvt export failed: {e}")))?;
    let digest = sha256_hex(&bytes);
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-studio.rvt\""));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    if let Ok(v) = HeaderValue::from_str(&digest) {
        h.insert(HeaderName::from_static("x-revcraft-sha256"), v);
    }
    Ok(res)
}

async fn export_studio_ifc4(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let ifc = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("ifc4 export failed: {e}")))?;
    let mut res = (StatusCode::OK, ifc.step_text).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-studio.ifc\""));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_dxf(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let dxf = w.export_plan_dxf(DEFAULT_VIEW_ID).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("dxf export failed: {e}")))?;
    let mut res = (StatusCode::OK, dxf).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-plan.dxf\""));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_svg(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let svg = w.export_sheet_svg(DEFAULT_SHEET_ID).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("svg export failed: {e}")))?;
    let mut res = (StatusCode::OK, svg).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml; charset=utf-8"));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_cobie(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<BTreeMap<String, String>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bundle = w.export_cobie_2_4();
    let sheets = BTreeMap::from([
        ("Facility".to_string(), bundle.facility_csv),
        ("Floor".to_string(), bundle.floor_csv),
        ("Space".to_string(), bundle.space_csv),
        ("Zone".to_string(), bundle.zone_csv),
        ("Type".to_string(), bundle.type_csv),
        ("Component".to_string(), bundle.component_csv),
        ("System".to_string(), bundle.system_csv),
        ("Assembly".to_string(), bundle.assembly_csv),
        ("Attribute".to_string(), bundle.attribute_csv),
        ("Coordinate".to_string(), bundle.coordinate_csv),
    ]);
    Ok(Json(sheets))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioAnalyticsSummary {
    pub schedule_duration_days: u32,
    pub critical_task_count: usize,
    pub qto_total_cost_summary: String,
    pub scan_total_points: usize,
    pub scan_occupied_voxels: usize,
    pub scan_out_of_tolerance_points: usize,
    pub scan_all_within_tolerance: bool,
    pub fabrication_spool_count: usize,
    pub fabrication_piece_count: usize,
    pub fabrication_total_length_m: f64,
    pub fabrication_total_mass_kg: f64,
    pub fabrication_shop_welds: u64,
    pub fabrication_field_welds: u64,
    pub renovation_phase_name: String,
    pub renovation_existing: usize,
    pub renovation_new: usize,
    pub renovation_demolished: usize,
    pub renovation_net_volume_m3: f64,
    pub coordination_checked_elements: usize,
    pub coordination_clash_count: usize,
    pub coordination_clash_free: bool,
}

async fn get_studio_analytics(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioAnalyticsSummary>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_analytics_inner(&state)?))
}

pub(crate) fn get_studio_analytics_inner(state: &StudioState) -> Result<StudioAnalyticsSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    let qto = w.evaluate_4d_5d_qto().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("4d/5d qto failed: {e}")))?;
    let scan = w
        .analyze_scan_deviations(DEFAULT_SCAN_ID, 0.02)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("scan analysis failed: {e}")))?;
    let fab = w
        .evaluate_all_fabrication_cut_lists()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("fabrication cut lists failed: {e}")))?;
    let reno = w
        .evaluate_phased_renovation_delta(DEFAULT_PHASE_ID)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("renovation delta failed: {e}")))?;
    let cv = w
        .evaluate_coordination_view(DEFAULT_COORD_VIEW_ID)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("coordination view failed: {e}")))?;

    let cost_summary = qto.totals_by_currency.iter().map(|(cur, amt)| format!("{cur} {amt:.2}")).collect::<Vec<_>>().join(", ");

    Ok(StudioAnalyticsSummary {
        schedule_duration_days: qto.project_duration_days,
        critical_task_count: qto.critical_task_ids.len(),
        qto_total_cost_summary: cost_summary,
        scan_total_points: scan.voxel_summary.total_points,
        scan_occupied_voxels: scan.voxel_summary.occupied_voxels,
        scan_out_of_tolerance_points: scan.total_out_of_tolerance_points,
        scan_all_within_tolerance: scan.all_within_tolerance,
        fabrication_spool_count: fab.spools.len(),
        fabrication_piece_count: fab.total_pieces,
        fabrication_total_length_m: fab.total_length_m,
        fabrication_total_mass_kg: fab.total_mass_kg,
        fabrication_shop_welds: fab.total_shop_welds,
        fabrication_field_welds: fab.total_field_welds,
        renovation_phase_name: reno.target_phase_name,
        renovation_existing: reno.total_existing,
        renovation_new: reno.total_new,
        renovation_demolished: reno.total_demolished,
        renovation_net_volume_m3: reno.total_net_volume_delta_m3,
        coordination_checked_elements: cv.checked_elements,
        coordination_clash_count: cv.findings.len(),
        coordination_clash_free: cv.clash_free,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioEngineeringQuery {
    pub design_code: Option<String>,
    pub support_type: Option<String>,
    pub structural_walls: Option<bool>,
    pub default_wall_assembly: Option<String>,
    pub saf_snap_tol_m: Option<f64>,
    pub fea_beam_udl_kn_m: Option<f64>,
    pub fea_slab_pressure_kpa: Option<f64>,
    pub mep_supply_head_m: Option<f64>,
    pub qto_cci: Option<f64>,
    pub generate_saf_xlsx: Option<bool>,
}

fn truncate_err_val(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out: String = trimmed.chars().take(32).collect();
    if trimmed.chars().count() > 32 {
        out.push_str("...");
    }
    out
}

pub(crate) fn build_engineering_suite_options(
    q: &StudioEngineeringQuery,
) -> Result<revcraft_engineering::EngineeringSuiteOptions, (StatusCode, String)> {
    let mut opts = revcraft_engineering::EngineeringSuiteOptions {
        generate_saf_xlsx: q.generate_saf_xlsx.unwrap_or(false),
        ..revcraft_engineering::EngineeringSuiteOptions::default()
    };

    if let Some(raw) = q.design_code.as_deref() {
        opts.design_code = match raw.trim().to_ascii_lowercase().as_str() {
            "aci318" => revcraft_engineering::bim::structural_code::DesignCode::Aci318_19,
            "ec2" => revcraft_engineering::bim::structural_code::DesignCode::Eurocode2,
            "both" => revcraft_engineering::bim::structural_code::DesignCode::Both,
            _ => {
                let shown = truncate_err_val(raw);
                return Err((StatusCode::BAD_REQUEST, format!("invalid design_code '{shown}'; expected aci318, ec2, or both")));
            }
        };
    }

    if let Some(raw) = q.support_type.as_deref() {
        opts.saf_support_type = match raw.trim().to_ascii_lowercase().as_str() {
            "rigid" => "Rigid".to_string(),
            "pinned" | "hinged" => "Hinged".to_string(),
            _ => {
                let shown = truncate_err_val(raw);
                return Err((StatusCode::BAD_REQUEST, format!("invalid support_type '{shown}'; expected rigid, pinned, or hinged")));
            }
        };
    }

    if let Some(sw) = q.structural_walls {
        opts.structural_walls = sw;
    }

    if let Some(raw) = q.default_wall_assembly.as_deref() {
        let trimmed = raw.trim();
        let char_len = trimmed.chars().count();
        if char_len == 0 || char_len > 64 || trimmed.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, "default_wall_assembly must be 1..=64 printable characters".to_string()));
        }
        opts.default_wall_assembly = trimmed.to_string();
    }

    if let Some(v) = q.saf_snap_tol_m {
        if !v.is_finite() || !(0.01..=2.0).contains(&v) {
            return Err((StatusCode::BAD_REQUEST, "saf_snap_tol_m must be finite within [0.01, 2.0]".to_string()));
        }
        opts.saf_snap_tol_m = v;
    }

    if let Some(v) = q.fea_beam_udl_kn_m {
        if !v.is_finite() || !(0.0..=500.0).contains(&v) {
            return Err((StatusCode::BAD_REQUEST, "fea_beam_udl_kn_m must be finite within [0.0, 500.0]".to_string()));
        }
        opts.fea_beam_udl_kn_m = v;
    }

    if let Some(v) = q.fea_slab_pressure_kpa {
        if !v.is_finite() || !(0.0..=200.0).contains(&v) {
            return Err((StatusCode::BAD_REQUEST, "fea_slab_pressure_kpa must be finite within [0.0, 200.0]".to_string()));
        }
        opts.fea_slab_pressure_kpa = v;
    }

    if let Some(v) = q.mep_supply_head_m {
        if !v.is_finite() || !(5.0..=200.0).contains(&v) {
            return Err((StatusCode::BAD_REQUEST, "mep_supply_head_m must be finite within [5.0, 200.0]".to_string()));
        }
        opts.mep_supply_head_m = v;
    }

    if let Some(v) = q.qto_cci {
        if !v.is_finite() || !(0.1..=10.0).contains(&v) {
            return Err((StatusCode::BAD_REQUEST, "qto_cci must be finite within [0.1, 10.0]".to_string()));
        }
        opts.qto_cci = v;
    }

    Ok(opts)
}

async fn get_studio_engineering_summary(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioEngineeringQuery>,
) -> Result<Json<revcraft_engineering::StudioEngineeringSuiteReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_engineering_summary_async(&state, &query).await?))
}

/// Bridges the live `RvtWriter` under a short read lock (model size is bounded by
/// `MAX_STUDIO_ELEMENTS`), drops the lock immediately, and executes the pure in-memory
/// engineering suite (including optional `Vec<u8>` SAF `.xlsx` assembly with zero disk I/O)
/// on a Tokio blocking worker thread so async workers and concurrent writers are never stalled.
pub(crate) async fn get_studio_engineering_summary_async(
    state: &StudioState,
    query: &StudioEngineeringQuery,
) -> Result<revcraft_engineering::StudioEngineeringSuiteReport, (StatusCode, String)> {
    let opts = build_engineering_suite_options(query)?;
    let (model, skipped_elements) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        revcraft_engineering::rvt_writer_to_bim_model_with_options(&w, &opts)
    };
    tokio::task::spawn_blocking(move || revcraft_engineering::run_engineering_suite_on_model(&model, skipped_elements, &opts))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("engineering worker task failed: {e}")))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioCloudStatus {
    pub project_id: String,
    pub revision: u64,
    pub workset_count: usize,
    pub open_issue_count: usize,
    pub active_presence_count: usize,
    pub artifact_count: usize,
}

async fn get_cloud_status(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<StudioCloudStatus>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("cloud load failed: {e}")))?;
    let presence = state.workshare.store.list_presence(&state.project_id, &principal.user, unix_now_s()).unwrap_or_default();
    let open_issue_count = project.issues.values().filter(|i| !matches!(i.status, IssueStatus::Closed | IssueStatus::Resolved)).count();
    Ok(Json(StudioCloudStatus {
        project_id: state.project_id,
        revision: project.revision,
        workset_count: project.worksets.len(),
        open_issue_count,
        active_presence_count: presence.len(),
        artifact_count: project.artifacts.len(),
    }))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioCloudSyncResponse {
    pub project_id: String,
    pub revision: u64,
    pub rvt_bytes: usize,
    pub rvt_sha256: String,
    pub artifact_id: String,
    pub clash_count: usize,
}

async fn sync_studio_to_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioCloudSyncResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(sync_studio_to_cloud_inner(&state, &principal.user)?))
}

pub(crate) fn sync_studio_to_cloud_inner(state: &StudioState, actor: &str) -> Result<StudioCloudSyncResponse, (StatusCode, String)> {
    let now = unix_now_s();

    let (rvt_bytes, mut delta_ops, live_ids) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let bytes = w.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("rvt serialize failed: {e}")))?;
        let mut ops = Vec::with_capacity(w.elements.len());
        let mut ids = std::collections::BTreeSet::new();
        for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
            let ws = workset_for_category(e.category);
            let mut properties = BTreeMap::new();
            properties.insert(
                "bbox_min".to_string(),
                serde_json::json!([ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])]),
            );
            properties.insert(
                "bbox_max".to_string(),
                serde_json::json!([ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])]),
            );
            let el_id = format!("el-{}", e.id);
            ids.insert(el_id.clone());
            ops.push(DeltaOp::Upsert { id: el_id, workset: ws.to_string(), category: format!("{:?}", e.category), properties });
        }
        (bytes, ops, ids)
    };

    let rvt_sha256 = sha256_hex(&rvt_bytes);
    let rvt_len = rvt_bytes.len();
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("cloud load failed: {e}")))?;

    for existing_id in project.elements.keys() {
        if existing_id.starts_with("el-") && !live_ids.contains(existing_id) {
            delta_ops.push(DeltaOp::Delete { id: existing_id.clone() });
        }
    }

    let mut borrowed_worksets: Vec<&'static str> = Vec::with_capacity(3);
    for ws in ["Architecture", "Structure", "MEP"] {
        if let Err(e) = state.workshare.store.borrow_workset(&state.project_id, actor, ws, now, 300) {
            for acquired in &borrowed_worksets {
                let _ = state.workshare.store.release_workset(&state.project_id, actor, acquired, false, now);
            }
            return Err((StatusCode::CONFLICT, format!("workset '{ws}' borrow failed: {e}")));
        }
        borrowed_worksets.push(ws);
    }

    let sync_result: Result<StudioCloudSyncResponse, (StatusCode, String)> = (|| {
        let resolutions = BTreeMap::new();
        let short_sha = rvt_sha256.get(..12).unwrap_or(&rvt_sha256);
        let outcome = state
            .workshare
            .store
            .sync_delta(SyncDeltaInput {
                project_id: &state.project_id,
                actor,
                base_revision: project.revision,
                ops: delta_ops,
                resolutions: &resolutions,
                message: format!("RevCraft Studio live sync (rvt sha256: {short_sha})"),
                now_s: now,
            })
            .map_err(|e| (StatusCode::CONFLICT, format!("cloud sync_delta failed: {e}")))?;

        let new_rev = outcome.new_revision;
        if let Some(blobs) = &state.workshare.blobs {
            blobs.put_bytes(&rvt_bytes).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("blob write failed: {e}")))?;
        }
        let art = state
            .workshare
            .store
            .attach_artifact(
                &state.project_id,
                actor,
                AttachArtifactInput {
                    name: format!("revcraft-studio-rev{new_rev}.rvt"),
                    kind: ArtifactKind::Rvt,
                    snapshot_tag: None,
                    package_id: None,
                },
                rvt_sha256.clone(),
                rvt_len,
                now,
            )
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("attach_artifact failed: {e}")))?;

        let matrix = state
            .workshare
            .store
            .compute_clash_matrix(&state.project_id, actor, 0.02)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("clash matrix failed: {e}")))?;

        Ok(StudioCloudSyncResponse {
            project_id: state.project_id.clone(),
            revision: new_rev,
            rvt_bytes: rvt_len,
            rvt_sha256,
            artifact_id: art.id,
            clash_count: matrix.total_clashes,
        })
    })();

    for acquired in &borrowed_worksets {
        let _ = state.workshare.store.release_workset(&state.project_id, actor, acquired, false, now);
    }

    if let Ok(ref synced) = sync_result {
        state.emit_studio_event("cloud_synced", actor, None, Some(format!("rev={}", synced.revision)));
    }
    sync_result
}

#[derive(Debug, Deserialize)]
struct StudioImportQuery {
    mode: Option<String>,
    filename: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioImportResponse {
    pub format: String,
    pub filename: String,
    pub mode: String,
    pub schema: String,
    pub imported_count: usize,
    pub skipped_count: usize,
    pub skipped_notes: Vec<String>,
    pub total_elements: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn category_from_revit_id(raw: i64) -> CategoryId {
    match raw {
        -2_000_011 => CategoryId::Wall,
        -2_000_023 => CategoryId::Door,
        -2_000_014 => CategoryId::Window,
        -2_000_032 => CategoryId::Floor,
        -2_000_038 => CategoryId::Ceiling,
        -2_000_035 => CategoryId::Roof,
        -2_000_100 => CategoryId::Column,
        -2_001_330 => CategoryId::StructuralColumn,
        -2_001_320 => CategoryId::Beam,
        -2_001_300 => CategoryId::StructuralFoundation,
        -2_008_000 => CategoryId::Duct,
        -2_008_130 => CategoryId::CableTray,
        -2_008_044 => CategoryId::Pipe,
        -2_000_170 => CategoryId::CurtainPanel,
        -2_000_171 => CategoryId::CurtainWallMullion,
        -2_000_120 => CategoryId::Stair,
        -2_000_126 => CategoryId::Railing,
        -2_000_151 => CategoryId::GenericModel,
        -2_000_080 => CategoryId::Furniture,
        -2_000_240 => CategoryId::Level,
        -2_000_220 => CategoryId::Grid,
        -2_000_279 => CategoryId::View,
        -2_003_100 => CategoryId::Sheet,
        -2_000_510 => CategoryId::Viewport,
        other => CategoryId::Custom(other),
    }
}

fn sanitize_box_m(mut min_m: [f64; 3], mut max_m: [f64; 3]) -> Option<FeetBox> {
    if !min_m.iter().all(|v| v.is_finite()) || !max_m.iter().all(|v| v.is_finite()) {
        return None;
    }
    for i in 0..3 {
        if min_m[i] > max_m[i] {
            std::mem::swap(&mut min_m[i], &mut max_m[i]);
        }
        if !(-MAX_COORD_M..=MAX_COORD_M).contains(&min_m[i]) || !(-MAX_COORD_M..=MAX_COORD_M).contains(&max_m[i]) {
            return None;
        }
        if (max_m[i] - min_m[i]) > MAX_DIM_M {
            return None;
        }
        if (max_m[i] - min_m[i]) < MIN_DIM_M {
            if min_m[i] + MIN_DIM_M <= MAX_COORD_M {
                max_m[i] = min_m[i] + MIN_DIM_M;
            } else {
                min_m[i] = max_m[i] - MIN_DIM_M;
            }
        }
    }
    Some(FeetBox {
        min: [m_to_ft(min_m[0]), m_to_ft(min_m[1]), m_to_ft(min_m[2])],
        max: [m_to_ft(max_m[0]), m_to_ft(max_m[1]), m_to_ft(max_m[2])],
    })
}

fn finite_pos_or_min(val: f64, floor: f64) -> Option<f64> {
    if val.is_finite() { Some(val.max(floor)) } else { None }
}

fn polygon_bounds_m(boundary: &[bimcraft_core::geom::P2]) -> Option<(f64, f64, f64, f64)> {
    if boundary.len() < 3 {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in boundary {
        if !p.0.is_finite() || !p.1.is_finite() {
            return None;
        }
        let x = p.0 / 1000.0;
        let y = p.1 / 1000.0;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    Some((min_x, max_x, min_y, max_y))
}

fn extract_elements_from_bimcraft_model(model: &bimcraft_core::model::Model) -> (Vec<(CategoryId, FeetBox)>, Vec<String>) {
    use bimcraft_core::model::Element;

    let mut level_elev_m: BTreeMap<bimcraft_core::ids::Guid, f64> = BTreeMap::new();
    for (id, elem) in model.elements.iter() {
        if let Element::Level(lvl) = elem
            && lvl.elevation.is_finite()
        {
            level_elev_m.insert(model.guid(*id), lvl.elevation / 1000.0);
        }
    }
    let wall_spans: BTreeMap<bimcraft_core::ids::Guid, ([f64; 2], [f64; 2], f64, f64)> = model
        .elements
        .iter()
        .filter_map(|(id, elem)| {
            if let Element::Wall(w) = elem {
                if !w.start.0.is_finite()
                    || !w.start.1.is_finite()
                    || !w.end.0.is_finite()
                    || !w.end.1.is_finite()
                    || !w.base_offset.is_finite()
                {
                    return None;
                }
                let z0 = level_elev_m.get(&w.level).copied().unwrap_or(0.0) + w.base_offset / 1000.0;
                let thick = match model.types.wall.get(&w.type_name) {
                    Some(t) => finite_pos_or_min(t.thickness / 1000.0, 0.05)?,
                    None => 0.2,
                };
                Some((model.guid(*id), ([w.start.0 / 1000.0, w.start.1 / 1000.0], [w.end.0 / 1000.0, w.end.1 / 1000.0], z0, thick)))
            } else {
                None
            }
        })
        .collect();

    let mut out = Vec::new();
    let mut skipped = Vec::new();

    for (id, elem) in model.elements.iter() {
        let extracted: Option<(CategoryId, [f64; 3], [f64; 3])> = match elem {
            Element::Wall(w) => {
                if !w.start.0.is_finite()
                    || !w.start.1.is_finite()
                    || !w.end.0.is_finite()
                    || !w.end.1.is_finite()
                    || !w.base_offset.is_finite()
                {
                    None
                } else {
                    let z0 = level_elev_m.get(&w.level).copied().unwrap_or(0.0) + w.base_offset / 1000.0;
                    let h = if let Some(tl) = w.top_level {
                        if !w.top_offset.is_finite() {
                            None
                        } else {
                            finite_pos_or_min(level_elev_m.get(&tl).copied().unwrap_or(z0 + 3.0) + w.top_offset / 1000.0 - z0, 0.2)
                        }
                    } else {
                        finite_pos_or_min(w.height / 1000.0, 0.2)
                    };
                    let half_t = match model.types.wall.get(&w.type_name) {
                        Some(t) => finite_pos_or_min(t.thickness / 2000.0, 0.02),
                        None => Some(0.1),
                    };
                    match (h, half_t) {
                        (Some(h), Some(half_t)) => {
                            let sx = w.start.0 / 1000.0;
                            let sy = w.start.1 / 1000.0;
                            let ex = w.end.0 / 1000.0;
                            let ey = w.end.1 / 1000.0;
                            Some((
                                CategoryId::Wall,
                                [sx.min(ex) - half_t, sy.min(ey) - half_t, z0],
                                [sx.max(ex) + half_t, sy.max(ey) + half_t, z0 + h],
                            ))
                        }
                        _ => None,
                    }
                }
            }
            Element::Floor(fl) => {
                if !fl.offset.is_finite() {
                    None
                } else if let Some((min_x, max_x, min_y, max_y)) = polygon_bounds_m(&fl.boundary) {
                    let z1 = level_elev_m.get(&fl.level).copied().unwrap_or(0.0) + fl.offset / 1000.0;
                    let thick = match model.types.floor.get(&fl.type_name) {
                        Some(t) => finite_pos_or_min(t.thickness / 1000.0, 0.05),
                        None => Some(0.25),
                    };
                    thick.map(|t| (CategoryId::Floor, [min_x, min_y, z1 - t], [max_x, max_y, z1]))
                } else {
                    None
                }
            }
            Element::Ceiling(cl) => {
                if !cl.offset.is_finite() {
                    None
                } else {
                    polygon_bounds_m(&cl.boundary).map(|(min_x, max_x, min_y, max_y)| {
                        let z0 = level_elev_m.get(&cl.level).copied().unwrap_or(0.0) + cl.offset / 1000.0;
                        (CategoryId::Ceiling, [min_x, min_y, z0], [max_x, max_y, z0 + 0.1])
                    })
                }
            }
            Element::Roof(rf) => {
                if !rf.offset.is_finite() {
                    None
                } else {
                    polygon_bounds_m(&rf.boundary).map(|(min_x, max_x, min_y, max_y)| {
                        let z0 = level_elev_m.get(&rf.level).copied().unwrap_or(0.0) + rf.offset / 1000.0;
                        (CategoryId::Roof, [min_x, min_y, z0], [max_x, max_y, z0 + 0.3])
                    })
                }
            }
            Element::Column(c) | Element::StructuralColumn(c) | Element::Footing(c) => {
                if !c.at.0.is_finite() || !c.at.1.is_finite() || !c.base_offset.is_finite() {
                    None
                } else {
                    let cat = match elem {
                        Element::Footing(_) => CategoryId::StructuralFoundation,
                        Element::StructuralColumn(_) => CategoryId::StructuralColumn,
                        _ => CategoryId::Column,
                    };
                    let z0 = level_elev_m.get(&c.level).copied().unwrap_or(0.0) + c.base_offset / 1000.0;
                    let h = if let Some(tl) = c.top_level {
                        if !c.top_offset.is_finite() {
                            None
                        } else {
                            finite_pos_or_min(level_elev_m.get(&tl).copied().unwrap_or(z0 + 3.0) + c.top_offset / 1000.0 - z0, 0.2)
                        }
                    } else {
                        finite_pos_or_min(c.height / 1000.0, 0.2)
                    };
                    let dims = match model.column_type(elem) {
                        Some(t) => finite_pos_or_min(t.width / 2000.0, 0.05).zip(finite_pos_or_min(t.depth / 2000.0, 0.05)),
                        None => Some((0.2, 0.2)),
                    };
                    match (h, dims) {
                        (Some(h), Some((hw, hd))) => {
                            let cx = c.at.0 / 1000.0;
                            let cy = c.at.1 / 1000.0;
                            Some((cat, [cx - hw, cy - hd, z0], [cx + hw, cy + hd, z0 + h]))
                        }
                        _ => None,
                    }
                }
            }
            Element::Beam(r)
            | Element::StripFooting(r)
            | Element::Pipe(r)
            | Element::Duct(r)
            | Element::Conduit(r)
            | Element::CableTray(r) => {
                let end_off = r.end_offset.unwrap_or(r.offset);
                if !r.start.0.is_finite()
                    || !r.start.1.is_finite()
                    || !r.end.0.is_finite()
                    || !r.end.1.is_finite()
                    || !r.offset.is_finite()
                    || !end_off.is_finite()
                {
                    None
                } else {
                    let cat = match elem {
                        Element::Beam(_) => CategoryId::Beam,
                        Element::StripFooting(_) => CategoryId::StructuralFoundation,
                        Element::Pipe(_) => CategoryId::Pipe,
                        Element::Duct(_) => CategoryId::Duct,
                        _ => CategoryId::CableTray,
                    };
                    let lvl_z = level_elev_m.get(&r.level).copied().unwrap_or(0.0);
                    let z_start = lvl_z + r.offset / 1000.0;
                    let z_end = lvl_z + end_off / 1000.0;
                    let dims = match model.run_type(elem) {
                        Some(t) => finite_pos_or_min(t.width / 2000.0, 0.025).zip(finite_pos_or_min(t.depth / 2000.0, 0.025)),
                        None => Some((0.15, 0.15)),
                    };
                    dims.map(|(hw, hd)| {
                        let sx = r.start.0 / 1000.0;
                        let sy = r.start.1 / 1000.0;
                        let ex = r.end.0 / 1000.0;
                        let ey = r.end.1 / 1000.0;
                        (
                            cat,
                            [sx.min(ex) - hw, sy.min(ey) - hw, z_start.min(z_end) - hd],
                            [sx.max(ex) + hw, sy.max(ey) + hw, z_start.max(z_end) + hd],
                        )
                    })
                }
            }
            Element::Door(op) | Element::Window(op) => {
                if !op.offset.is_finite() || !op.sill.is_finite() {
                    None
                } else {
                    let is_door = matches!(elem, Element::Door(_));
                    let cat = if is_door { CategoryId::Door } else { CategoryId::Window };
                    wall_spans.get(&op.host).and_then(|(s, e, wz0, thick)| {
                        let dx = e[0] - s[0];
                        let dy = e[1] - s[1];
                        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
                        let ux = dx / len;
                        let uy = dy / len;
                        let off = (op.offset / 1000.0).clamp(0.0, len);
                        let cx = s[0] + ux * off;
                        let cy = s[1] + uy * off;
                        let (w_m, h_m) = if is_door {
                            match model.types.door.get(&op.type_name) {
                                Some(t) => (finite_pos_or_min(t.width / 1000.0, 0.2)?, finite_pos_or_min(t.height / 1000.0, 0.2)?),
                                None => (0.9, 2.1),
                            }
                        } else {
                            match model.types.window.get(&op.type_name) {
                                Some(t) => (finite_pos_or_min(t.width / 1000.0, 0.2)?, finite_pos_or_min(t.height / 1000.0, 0.2)?),
                                None => (1.2, 1.2),
                            }
                        };
                        let half_w = 0.5 * w_m;
                        let half_t = 0.5 * thick;
                        let z0 = wz0 + (op.sill / 1000.0).max(0.0);
                        Some((
                            cat,
                            [cx - half_w.max(half_t), cy - half_w.max(half_t), z0],
                            [cx + half_w.max(half_t), cy + half_w.max(half_t), z0 + h_m],
                        ))
                    })
                }
            }
            Element::Level(_) | Element::Grid(_) | Element::Room(_) | Element::Tag(_) | Element::Dimension(_) => continue,
            _ => {
                skipped.push(format!("Element {id}: category not mapped to studio 3D box"));
                continue;
            }
        };

        if let Some((cat, min_m, max_m)) = extracted {
            if let Some(bbox) = sanitize_box_m(min_m, max_m) {
                out.push((cat, bbox));
            } else {
                skipped.push(format!("Element {id}: non-finite or out-of-range bounding box"));
            }
        } else {
            skipped.push(format!("Element {id}: non-finite or incomplete geometry"));
        }
    }

    (out, skipped)
}

struct ParsedImportBatch {
    schema: String,
    elements: Vec<(CategoryId, FeetBox)>,
    notes: Vec<String>,
}

fn parse_ifc_for_studio(bytes: &[u8], filename: &str) -> Result<ParsedImportBatch, (StatusCode, String)> {
    if bytes.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "empty IFC payload".to_string()));
    }
    let imported = bimcraft_core::import::ifc(bytes, filename).map_err(|e| (StatusCode::BAD_REQUEST, format!("IFC import failed: {e}")))?;
    let (elements, mut notes) = extract_elements_from_bimcraft_model(&imported.model);
    notes.extend(imported.skipped);
    Ok(ParsedImportBatch { schema: imported.schema, elements, notes })
}

fn parse_rvt_for_studio(bytes: &[u8], filename: &str) -> Result<ParsedImportBatch, (StatusCode, String)> {
    if bytes.len() < 8 {
        return Err((StatusCode::BAD_REQUEST, "empty or truncated RVT payload".to_string()));
    }
    let mut revit = bimcraft_rvt::Revit::from_bytes(bytes.to_vec(), bimcraft_rvt::Limits::default())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid RVT container: {e}")))?;
    let release =
        revit.basic_file_info().ok().and_then(|i| i.property("Format").and_then(|v| v.trim().parse::<u32>().ok())).unwrap_or(2025);
    let schema = format!("RVT-{release}");

    let mut elements = Vec::new();
    let mut notes = Vec::new();
    if let Ok(detailed) = revit.detailed_inventory() {
        for de in detailed.elements_detail {
            if !de.placed {
                continue;
            }
            let cat = category_from_revit_id(de.category);
            if !is_3d_model_category(cat) {
                continue;
            }
            let min_m = [de.bbox_min_mm[0] / 1000.0, de.bbox_min_mm[1] / 1000.0, de.bbox_min_mm[2] / 1000.0];
            let max_m = [de.bbox_max_mm[0] / 1000.0, de.bbox_max_mm[1] / 1000.0, de.bbox_max_mm[2] / 1000.0];
            if let Some(bbox) = sanitize_box_m(min_m, max_m) {
                elements.push((cat, bbox));
            } else {
                notes.push(format!("RVT element {}: out-of-range bounding box skipped", de.id));
            }
        }
    }

    if elements.is_empty() {
        let imported =
            bimcraft_rvt::import(bytes, filename).map_err(|e| (StatusCode::BAD_REQUEST, format!("RVT parametric import failed: {e}")))?;
        let (fallback, mut extra_notes) = extract_elements_from_bimcraft_model(&imported.model);
        elements = fallback;
        notes.extend(imported.skipped);
        notes.append(&mut extra_notes);
    }

    Ok(ParsedImportBatch { schema, elements, notes })
}

impl StudioState {
    /// Imports a `.ifc` or `.rvt` byte payload into the active studio model (`mode`: `"merge"` or `"replace"`),
    /// enforcing active collaborator workset leases, bounded element caps, atomic undo/redo, and WS broadcast.
    pub fn import_file_bytes(
        &self,
        format: &str,
        mode: &str,
        filename: &str,
        actor: &str,
        bytes: &[u8],
    ) -> Result<StudioImportResponse, (StatusCode, String)> {
        if bytes.len() > MAX_IMPORT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("import file exceeds {MAX_IMPORT_BYTES} bytes")));
        }
        let replace = match mode {
            "merge" => false,
            "replace" => true,
            other => return Err((StatusCode::BAD_REQUEST, format!("invalid import mode '{other}' (expected 'merge' or 'replace')"))),
        };
        let clean_name = filename
            .trim()
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            .unwrap_or(if format == "ifc" { "imported.ifc" } else { "imported.rvt" })
            .to_string();

        let ParsedImportBatch { schema, elements: parsed, notes } = match format {
            "ifc" => parse_ifc_for_studio(bytes, &clean_name)?,
            "rvt" => parse_rvt_for_studio(bytes, &clean_name)?,
            other => return Err((StatusCode::BAD_REQUEST, format!("unsupported import format '{other}'"))),
        };
        if parsed.is_empty() {
            return Err((StatusCode::BAD_REQUEST, format!("no supported 3D elements found in {clean_name}")));
        }

        let mut w = self.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut hist = self.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

        let mut touched_worksets: BTreeSet<&'static str> = parsed.iter().map(|(cat, _)| workset_for_category(*cat)).collect();
        if replace {
            for existing in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
                touched_worksets.insert(workset_for_category(existing.category));
            }
        }
        for ws in touched_worksets {
            ensure_workset_not_locked_by_other(self, actor, ws)?;
        }

        let existing_3d_count = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).count();
        let projected_total = if replace {
            w.elements.len().saturating_sub(existing_3d_count).saturating_add(parsed.len())
        } else {
            w.elements.len().saturating_add(parsed.len())
        };
        if projected_total > MAX_STUDIO_ELEMENTS {
            return Err((StatusCode::BAD_REQUEST, format!("import would exceed element limit ({MAX_STUDIO_ELEMENTS})")));
        }

        let mut next_id = w.elements.iter().map(|e| e.id).max().unwrap_or(2000).max(2000);
        if next_id.checked_add(u32::try_from(parsed.len()).unwrap_or(u32::MAX)).is_none() {
            return Err((StatusCode::BAD_REQUEST, "element ID space exhausted".to_string()));
        }

        let mut replaced_elements = Vec::new();
        let mut replaced_phases = Vec::new();
        if replace {
            let mut removed_ids = BTreeSet::new();
            let mut kept = Vec::with_capacity(w.elements.len());
            for e in w.elements.drain(..) {
                if e.placed && is_3d_model_category(e.category) {
                    removed_ids.insert(e.id);
                    replaced_elements.push(e);
                } else {
                    kept.push(e);
                }
            }
            w.elements = kept;
            let mut kept_phases = Vec::with_capacity(w.element_phases.len());
            for ep in w.element_phases.drain(..) {
                if removed_ids.contains(&ep.element_id) {
                    replaced_phases.push(ep);
                } else {
                    kept_phases.push(ep);
                }
            }
            w.element_phases = kept_phases;
            let mut cat = self.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            for id in &removed_ids {
                cat.element_meta.remove(id);
            }
        }

        let default_level_id = w.levels.first().map_or(1001, |l| l.id);
        let mut added_elements = Vec::with_capacity(parsed.len());
        let mut added_phases = Vec::with_capacity(parsed.len());

        for (cat, bbox) in parsed {
            next_id = next_id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "element ID space exhausted".to_string()))?;
            let spec = ElementSpec { id: next_id, category: cat, placed: true, bbox, refs: vec![u64::from(default_level_id)] };
            w.add_element(spec.clone());
            let _ = w.assign_element_phase(next_id, DEFAULT_PHASE_ID, None);
            if let Some(ep) = w.element_phases.iter().find(|ep| ep.element_id == next_id).copied() {
                added_phases.push(ep);
            }
            added_elements.push(spec);
        }

        let imported_count = added_elements.len();
        hist.push_undo(StudioCommand::Imported { replaced_elements, replaced_phases, added_elements, added_phases });
        let undo_depth = hist.undo_stack.len();
        let redo_depth = hist.redo_stack.len();
        let total_elements = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).count();
        drop(hist);
        drop(w);

        self.emit_studio_event("model_imported", actor, None, Some(format!("{format}:{mode}:{imported_count}")));

        let skipped_count = notes.len();
        let skipped_notes = notes.into_iter().take(MAX_IMPORT_SKIPPED_NOTES).collect();
        Ok(StudioImportResponse {
            format: format.to_string(),
            filename: clean_name,
            mode: mode.to_string(),
            schema,
            imported_count,
            skipped_count,
            skipped_notes,
            total_elements,
            undo_depth,
            redo_depth,
        })
    }
}

async fn import_studio_ifc(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<StudioImportQuery>,
    body: Bytes,
) -> Result<Json<StudioImportResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let mode = q.mode.as_deref().unwrap_or("merge");
    let filename = q.filename.as_deref().unwrap_or("uploaded.ifc");
    let resp = state.import_file_bytes("ifc", mode, filename, &principal.user, &body)?;
    Ok(Json(resp))
}

async fn import_studio_rvt(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<StudioImportQuery>,
    body: Bytes,
) -> Result<Json<StudioImportResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let mode = q.mode.as_deref().unwrap_or("merge");
    let filename = q.filename.as_deref().unwrap_or("uploaded.rvt");
    let resp = state.import_file_bytes("rvt", mode, filename, &principal.user, &body)?;
    Ok(Json(resp))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioBcfPinDto {
    pub id: String,
    pub title: String,
    pub description: String,
    pub kind: IssueKind,
    pub priority: IssuePriority,
    pub status: IssueStatus,
    pub created_by: String,
    pub created_at_s: u64,
    pub element_ids: Vec<String>,
    pub pin_m: [f64; 3],
    pub camera_position_m: Option<[f64; 3]>,
}

#[derive(Debug, Deserialize)]
pub struct CreateStudioBcfPinRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_bcf_kind")]
    pub kind: IssueKind,
    #[serde(default = "default_bcf_priority")]
    pub priority: IssuePriority,
    #[serde(default)]
    pub element_ids: Vec<String>,
    pub pin_m: [f64; 3],
    #[serde(default)]
    pub camera_position_m: Option<[f64; 3]>,
}

const fn default_bcf_kind() -> IssueKind {
    IssueKind::Clash
}

const fn default_bcf_priority() -> IssuePriority {
    IssuePriority::High
}

#[derive(Debug, Deserialize)]
pub struct TransitionStudioBcfPinRequest {
    pub status: IssueStatus,
    #[serde(default)]
    pub note: Option<String>,
}

pub(crate) fn map_workshare_error(err: WorkshareError) -> (StatusCode, String) {
    match err {
        WorkshareError::Unauthenticated(m) => (StatusCode::UNAUTHORIZED, m),
        WorkshareError::Unauthorized { .. } => (StatusCode::FORBIDDEN, err.to_string()),
        WorkshareError::ProjectNotFound(_)
        | WorkshareError::WorksetNotFound(_)
        | WorkshareError::SnapshotNotFound(_)
        | WorkshareError::NotFound(_) => (StatusCode::NOT_FOUND, err.to_string()),
        WorkshareError::ProjectAlreadyExists(_)
        | WorkshareError::WorksetAlreadyExists(_)
        | WorkshareError::WorksetLocked { .. }
        | WorkshareError::InvalidBaseRevision { .. }
        | WorkshareError::Conflicts(_)
        | WorkshareError::SnapshotAlreadyExists(_)
        | WorkshareError::Conflict(_) => (StatusCode::CONFLICT, err.to_string()),
        WorkshareError::InvalidInput(m) => (StatusCode::BAD_REQUEST, m),
        WorkshareError::Persistence(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal storage error".to_string()),
    }
}

fn validate_bcf_title(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_BCF_TITLE_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("title must be 1..={MAX_BCF_TITLE_LEN} bytes")));
    }
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "title must not contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn validate_bcf_text(name: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{name} exceeds {max_len} bytes")));
    }
    if trimmed.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_bcf_element_ids(raw: &[String]) -> Result<Vec<String>, (StatusCode, String)> {
    if raw.len() > MAX_BCF_ELEMENT_IDS {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids exceeds {MAX_BCF_ELEMENT_IDS} entries")));
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = BTreeSet::new();
    for id in raw {
        let trimmed = id.trim();
        if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, "element_ids entries must be 1..=64 printable bytes".to_string()));
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

pub(crate) fn build_pin_viewpoint(pin_m: [f64; 3], camera_position_m: Option<[f64; 3]>) -> Result<IssueViewpoint, (StatusCode, String)> {
    validate_coord("pin_m.x", pin_m[0])?;
    validate_coord("pin_m.y", pin_m[1])?;
    validate_coord("pin_m.z", pin_m[2])?;
    let cam = if let Some(c) = camera_position_m {
        validate_coord("camera_position_m.x", c[0])?;
        validate_coord("camera_position_m.y", c[1])?;
        validate_coord("camera_position_m.z", c[2])?;
        let dx = c[0] - pin_m[0];
        let dy = c[1] - pin_m[1];
        let dz = c[2] - pin_m[2];
        if (dx * dx + dy * dy + dz * dz) <= 1e-6 {
            return Err((StatusCode::BAD_REQUEST, "camera_position_m must be distinct from pin_m".to_string()));
        }
        c
    } else {
        let cx = if pin_m[0] + 4.0 <= MAX_COORD_M { pin_m[0] + 4.0 } else { pin_m[0] - 4.0 };
        let cy = if pin_m[1] - 4.0 >= -MAX_COORD_M { pin_m[1] - 4.0 } else { pin_m[1] + 4.0 };
        let cz = if pin_m[2] + 3.0 <= MAX_COORD_M { pin_m[2] + 3.0 } else { pin_m[2] - 3.0 };
        [cx, cy, cz]
    };
    let vp = IssueViewpoint {
        camera_position_m: cam,
        camera_target_m: pin_m,
        camera_up: [0.0, 0.0, 1.0],
        section_box_min_m: None,
        section_box_max_m: None,
    };
    vp.validate().map_err(map_workshare_error)?;
    Ok(vp)
}

fn issue_to_pin_dto(issue: CoordinationIssue, element_centers: &BTreeMap<String, [f64; 3]>) -> StudioBcfPinDto {
    let (pin_m, camera_position_m) = if let Some(vp) = issue.viewpoint {
        (vp.camera_target_m, Some(vp.camera_position_m))
    } else {
        let mut sum = [0.0_f64; 3];
        let mut count = 0_usize;
        for eid in &issue.element_ids {
            if let Some(c) = element_centers.get(eid) {
                sum[0] += c[0];
                sum[1] += c[1];
                sum[2] += c[2];
                count += 1;
            }
        }
        let fallback = if count > 0 { [sum[0] / count as f64, sum[1] / count as f64, sum[2] / count as f64] } else { [5.0, 4.0, 2.0] };
        (fallback, None)
    };
    StudioBcfPinDto {
        id: issue.id,
        title: issue.title,
        description: issue.description,
        kind: issue.kind,
        priority: issue.priority,
        status: issue.status,
        created_by: issue.created_by,
        created_at_s: issue.created_at_s,
        element_ids: issue.element_ids,
        pin_m,
        camera_position_m,
    }
}

fn collect_element_centers_m(state: &StudioState) -> Result<BTreeMap<String, [f64; 3]>, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut map = BTreeMap::new();
    for e in &w.elements {
        if e.placed && is_3d_model_category(e.category) {
            let cx = ft_to_m((e.bbox.min[0] + e.bbox.max[0]) * 0.5);
            let cy = ft_to_m((e.bbox.min[1] + e.bbox.max[1]) * 0.5);
            let cz = ft_to_m(e.bbox.max[2]);
            map.insert(format!("el-{}", e.id), [cx, cy, cz]);
        }
    }
    Ok(map)
}

async fn list_studio_bcf_pins(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<StudioBcfPinDto>>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_studio_bcf_pins_inner(&state)?))
}

pub(crate) fn list_studio_bcf_pins_inner(state: &StudioState) -> Result<Vec<StudioBcfPinDto>, (StatusCode, String)> {
    let project = state.workshare.store.load_project(&state.project_id).map_err(map_workshare_error)?;
    let mut issues: Vec<_> = project.issues.into_values().collect();
    issues.sort_by(|a, b| b.updated_at_s.cmp(&a.updated_at_s).then_with(|| a.id.cmp(&b.id)));
    let centers = collect_element_centers_m(state)?;
    let pins = issues.into_iter().map(|i| issue_to_pin_dto(i, &centers)).collect();
    Ok(pins)
}

async fn create_studio_bcf_pin(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateStudioBcfPinRequest>,
) -> Result<(StatusCode, Json<StudioBcfPinDto>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Reviewer)?;
    Ok((StatusCode::CREATED, Json(create_studio_bcf_pin_inner(&state, &principal.user, req)?)))
}

pub(crate) fn create_studio_bcf_pin_inner(
    state: &StudioState,
    actor: &str,
    req: CreateStudioBcfPinRequest,
) -> Result<StudioBcfPinDto, (StatusCode, String)> {
    let title = validate_bcf_title(&req.title)?;
    let description = validate_bcf_text("description", &req.description, MAX_BCF_DESC_LEN)?;
    let element_ids = validate_bcf_element_ids(&req.element_ids)?;
    let viewpoint = build_pin_viewpoint(req.pin_m, req.camera_position_m)?;

    let input = CreateIssueInput {
        title,
        description,
        kind: req.kind,
        priority: req.priority,
        assignee: None,
        due_date: None,
        element_ids,
        viewpoint: Some(viewpoint),
    };
    let issue = state.workshare.store.create_issue(&state.project_id, actor, input, unix_now_s()).map_err(map_workshare_error)?;
    state.emit_studio_event("bcf_pin_created", actor, None, Some(issue.id.clone()));
    let centers = collect_element_centers_m(state)?;
    Ok(issue_to_pin_dto(issue, &centers))
}

async fn transition_studio_bcf_pin(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<TransitionStudioBcfPinRequest>,
) -> Result<Json<StudioBcfPinDto>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Reviewer)?;
    let clean_id = id.trim();
    if clean_id.is_empty() || clean_id.len() > 64 || clean_id.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "invalid BCF issue id".to_string()));
    }
    let note = match req.note {
        Some(n) => {
            let clean = validate_bcf_text("note", &n, MAX_BCF_NOTE_LEN)?;
            if clean.is_empty() { None } else { Some(clean) }
        }
        None => None,
    };
    let input = TransitionIssueInput { status: req.status, assignee: None, note };
    let issue = state
        .workshare
        .store
        .transition_issue(&state.project_id, &principal.user, clean_id, input, unix_now_s())
        .map_err(map_workshare_error)?;
    state.emit_studio_event("bcf_pin_updated", &principal.user, None, Some(format!("{}:{:?}", issue.id, issue.status)));
    let centers = collect_element_centers_m(&state)?;
    Ok(Json(issue_to_pin_dto(issue, &centers)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::{Method, Request};
    use http_body_util::BodyExt;
    use hyper_util::rt::TokioIo;
    use std::net::SocketAddr;
    use tempfile::TempDir;

    struct TestStudio {
        _dir: TempDir,
        addr: SocketAddr,
        state: StudioState,
        admin_tok: String,
        editor_tok: String,
        reviewer_tok: String,
        viewer_tok: String,
        outsider_tok: String,
        wrong_scope_tok: String,
        valid_api_key: String,
        revoked_api_key: String,
    }

    async fn spawn_test_studio() -> TestStudio {
        let dir = TempDir::new().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("studio.db")).unwrap();
        let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
        let mut auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).unwrap();
        let now = unix_now_s();

        let valid_api_key = "revcraft_live_test_api_key_0123456789".to_string();
        let revoked_api_key = "revcraft_revoked_test_api_key_0123456".to_string();
        auth.register_api_key(&valid_api_key, "studio-viewer", None, None).unwrap();
        auth.register_api_key(&revoked_api_key, "studio-viewer", None, None).unwrap();
        assert!(auth.revoke_api_key(&revoked_api_key));

        let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).unwrap();
        let editor_tok = auth.issue_jwt("studio-editor", 3600, now, None).unwrap();
        let reviewer_tok = auth.issue_jwt("studio-reviewer", 3600, now, None).unwrap();
        let viewer_tok = auth.issue_jwt("studio-viewer", 3600, now, None).unwrap();
        let outsider_tok = auth.issue_jwt("studio-outsider", 3600, now, None).unwrap();
        let wrong_scope_tok = auth.issue_jwt("studio-admin", 3600, now, Some(vec!["other-project".to_string()])).unwrap();

        let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-editor", Role::Editor, now).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-reviewer", Role::Reviewer, now).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now).unwrap();

        let router = build_studio_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        TestStudio {
            _dir: dir,
            addr,
            state,
            admin_tok,
            editor_tok,
            reviewer_tok,
            viewer_tok,
            outsider_tok,
            wrong_scope_tok,
            valid_api_key,
            revoked_api_key,
        }
    }

    async fn http_call_with_headers(
        addr: SocketAddr,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        api_key: Option<&str>,
        json_body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder().method(method).uri(path).header(header::HOST, addr.to_string());
        if let Some(t) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if let Some(k) = api_key {
            builder = builder.header("x-api-key", k);
        }
        let req = if let Some(b) = json_body {
            builder.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())).unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let res = sender.send_request(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, headers, bytes)
    }

    async fn http_call(
        addr: SocketAddr,
        method: Method,
        path: &str,
        token: Option<&str>,
        json_body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        http_call_with_headers(addr, method, path, token, None, json_body).await
    }

    #[tokio::test]
    async fn studio_ui_html_js_csp_and_route_parity_served_cleanly() {
        let s = spawn_test_studio().await;
        let (status, headers, body) = http_call(s.addr, Method::GET, "/", None, None).await;
        assert_eq!(status, StatusCode::OK);
        let csp = headers.get("content-security-policy").unwrap().to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("script-src 'self';"));
        assert!(csp.contains("connect-src 'self' ws: wss:"));
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
        assert_eq!(headers.get("cache-control").unwrap(), "no-store");
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains("RevCraft Studio"));
        assert!(html.contains(r#"<script src="/app.js" defer></script>"#));
        assert!(!html.contains("https://"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("innerHTML"));
        assert!(!html.contains("outerHTML"));
        assert!(!html.contains("onclick="));
        assert!(!html.contains("onchange="));
        assert!(!html.contains("oninput="));
        for cat in ["Wall", "Floor", "Roof", "Door", "Window", "Column", "Beam", "Pipe", "Duct"] {
            assert!(html.contains(&format!(r#"value="{cat}""#)), "missing category option {cat}");
        }
        for dom_id in [
            "ws-status",
            "btn-undo",
            "btn-redo",
            "sb-enabled",
            "sb-min-x",
            "sb-max-x",
            "sb-min-y",
            "sb-max-y",
            "sb-min-z",
            "sb-max-z",
            "btn-sb-apply",
            "btn-sb-reset",
        ] {
            assert!(html.contains(&format!(r#"id="{dom_id}""#)), "missing Phase 2 DOM id {dom_id}");
        }

        let (js_status, js_headers, js_body) = http_call(s.addr, Method::GET, "/app.js", None, None).await;
        assert_eq!(js_status, StatusCode::OK);
        assert!(js_headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/javascript"));
        assert_eq!(js_headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(js_headers.get("cache-control").unwrap(), "no-store");
        let js = String::from_utf8(js_body).unwrap();
        assert!(!js.contains("innerHTML"));
        assert!(!js.contains("outerHTML"));
        assert!(!js.contains("insertAdjacentHTML"));
        assert!(!js.contains("eval("));
        assert!(!js.contains("new Function"));
        assert!(!js.contains("https://"));
        for route in [
            "/api/studio/undo",
            "/api/studio/redo",
            "/api/studio/section-box",
            "/api/studio/collaboration",
            "/api/studio/presence",
            "/api/studio/ws-ticket",
            "/api/studio/ws",
        ] {
            assert!(js.contains(route), "studio_app.js missing Phase 2 route {route}");
        }
        assert!(!js.contains("http://"));
        for route in [
            "/api/studio/scene",
            "/api/studio/analytics/summary",
            "/api/studio/cloud/status",
            "/api/studio/elements",
            "/api/studio/cloud/sync",
            "/api/studio/export/svg",
            "/api/studio/export/",
        ] {
            assert!(js.contains(route), "expected route '{route}' in studio_app.js");
        }

        let (h_status, _, h_body) = http_call(s.addr, Method::GET, "/api/studio/health", None, None).await;
        assert_eq!(h_status, StatusCode::OK);
        let h: StudioHealthResponse = serde_json::from_slice(&h_body).unwrap();
        assert_eq!(h.status, "ok");
        assert_eq!(h.engine, "revcraft-studio-ui");

        // Merged revcraft-cloud-workshare /healthz route is live
        let (ws_health, _, _) = http_call(s.addr, Method::GET, "/healthz", None, None).await;
        assert_eq!(ws_health, StatusCode::OK);
    }

    #[tokio::test]
    async fn studio_rbac_enforces_jwt_api_key_scope_and_role_boundaries() {
        let s = spawn_test_studio().await;

        // Unauthenticated & bad JWT rejected with 401
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some("bad.jwt.token"), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // X-API-Key: valid succeeds (200), invalid & revoked rejected (401)
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some(&s.valid_api_key), None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some("invalid_key_1234567890"), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some(&s.revoked_api_key), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Project-scoped JWT mismatch and non-member rejected with 403
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.wrong_scope_tok), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.outsider_tok), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Viewer can read scene, analytics, cloud status, and all 5 exports
        for path in [
            "/api/studio/scene",
            "/api/studio/analytics/summary",
            "/api/studio/cloud/status",
            "/api/studio/export/rvt",
            "/api/studio/export/ifc4",
            "/api/studio/export/dxf",
            "/api/studio/export/svg",
            "/api/studio/export/cobie",
        ] {
            let (st, _, _) = http_call(s.addr, Method::GET, path, Some(&s.viewer_tok), None).await;
            assert_eq!(st, StatusCode::OK, "Viewer should read {path}");
        }

        // Viewer and Reviewer are forbidden (403) from mutating elements or syncing to cloud
        let payload = r#"{"category":"Wall","x_m":1.0,"y_m":1.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#;
        for tok in [&s.viewer_tok, &s.reviewer_tok] {
            let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(tok), None).await;
            assert_eq!(st, StatusCode::OK);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(tok), Some(payload)).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn studio_end_to_end_scene_authoring_exports_analytics_and_cloud_sync() {
        let s = spawn_test_studio().await;

        // 1. Live 3D scene
        let (st, _, body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let scene: StudioSceneResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(scene.elements.len(), 11);
        assert_eq!(scene.point_cloud_samples_m.len(), 4);

        // 2. Parametric element authoring (Editor role permitted)
        let payload = r#"{"category":"Column","x_m":3.0,"y_m":3.0,"z_m":0.0,"length_x_m":0.4,"width_y_m":0.4,"height_z_m":3.4}"#;
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(payload)).await;
        assert_eq!(st, StatusCode::CREATED);
        let created: SceneElementDto = serde_json::from_slice(&body).unwrap();
        assert_eq!(created.category, "Column");
        assert_eq!(created.phase_created.as_deref(), Some("Renovation"));
        let (_, _, body2) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.admin_tok), None).await;
        let scene2: StudioSceneResponse = serde_json::from_slice(&body2).unwrap();
        assert_eq!(scene2.elements.len(), 12);

        // 3. Live .rvt, IFC4, DXF R12, SVG 1.1, and COBie 2.4 exports
        let (st, headers, rvt_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(&rvt_bytes[..8], &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        assert_eq!(headers.get("x-revcraft-sha256").unwrap().to_str().unwrap(), sha256_hex(&rvt_bytes));

        let (st, _, ifc_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let ifc_text = String::from_utf8(ifc_bytes).unwrap();
        assert!(ifc_text.starts_with("ISO-10303-21;"));
        assert!(ifc_text.contains("IFC4"));

        let (st, _, dxf_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/dxf", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let dxf_text = String::from_utf8(dxf_bytes).unwrap();
        assert!(dxf_text.contains("AC1009"));
        assert!(dxf_text.contains("$MEASUREMENT"));

        let (st, _, svg_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/svg", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8(svg_bytes).unwrap().contains("<svg"));

        let (st, _, cobie_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/cobie", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let sheets: BTreeMap<String, String> = serde_json::from_slice(&cobie_bytes).unwrap();
        assert_eq!(sheets.len(), 10);
        assert!(sheets.contains_key("Facility"));
        assert!(sheets.contains_key("Component"));

        // 4. Live Phases 14 & 15 analytics
        let (st, _, a_body) = http_call(s.addr, Method::GET, "/api/studio/analytics/summary", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let a: StudioAnalyticsSummary = serde_json::from_slice(&a_body).unwrap();
        assert_eq!(a.schedule_duration_days, 24);
        assert_eq!(a.scan_total_points, 4);
        assert_eq!(a.fabrication_spool_count, 2);
        assert_eq!(a.renovation_phase_name, "Renovation");
        assert_eq!(a.coordination_clash_count, 1);
        assert!(!a.coordination_clash_free);

        // 5. Live Cloud Workshare Sync #1 -> revision 1 + clash_count == 7 + leases released
        let (st, _, s_body) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let synced: StudioCloudSyncResponse = serde_json::from_slice(&s_body).unwrap();
        assert_eq!(synced.revision, 1);
        assert!(synced.rvt_bytes > 1024);
        assert!(!synced.artifact_id.is_empty());
        assert_eq!(synced.clash_count, 7);

        // Verify leases were released: another editor can borrow MEP, which then causes 409 Conflict on admin sync
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", now, 300).unwrap();
        let (st_locked, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st_locked, StatusCode::CONFLICT);
        // Verify admin's partial Architecture/Structure leases were rolled back on conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now, 300).unwrap();
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", false, now).unwrap();
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", false, now).unwrap();

        // 6. Repeated Cloud Workshare Sync #2 -> revision 2
        let (st2, _, s_body2) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st2, StatusCode::OK);
        let synced2: StudioCloudSyncResponse = serde_json::from_slice(&s_body2).unwrap();
        assert_eq!(synced2.revision, 2);
        assert_eq!(synced2.clash_count, 7);

        let (st, _, rev_body) = http_call(s.addr, Method::GET, "/v1/projects/studio-showcase/revisions", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let rev_text = String::from_utf8(rev_body).unwrap();
        assert!(rev_text.contains("RevCraft Studio live sync"));
    }

    #[tokio::test]
    async fn studio_negative_and_adversarial_element_validation() {
        let s = spawn_test_studio().await;
        let bad_cases = [
            // Unsupported category
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Spaceship","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":1.0,"width_y_m":1.0,"height_z_m":1.0}"#,
            ),
            // Out-of-range coord (> 10_000)
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":10000.1,"y_m":0.0,"z_m":0.0,"length_x_m":1.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Zero/negative/too-small/too-large dimensions
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":0.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":0.005,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":500.1,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":-1.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Unknown level_id
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","level_id":9999,"x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Zero element id
            (
                StatusCode::BAD_REQUEST,
                r#"{"id":0,"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Duplicate existing id 2001
            (
                StatusCode::CONFLICT,
                r#"{"id":2001,"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
        ];
        for (expected, body) in bad_cases {
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st, expected, "unexpected status for body: {body}");
        }

        // Exact boundary coordinates (-10_000, +10_000) & min/max dims accepted
        let boundary_ok =
            r#"{"category":"Door","x_m":-10000.0,"y_m":10000.0,"z_m":0.0,"length_x_m":0.01,"width_y_m":500.0,"height_z_m":2.1}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(boundary_ok)).await;
        assert_eq!(st, StatusCode::CREATED);

        // Oversized body (> 512 KiB) rejected with 413 Payload Too Large
        let huge = format!("{{\"category\":\"{}\"}}", "A".repeat(MAX_STUDIO_BODY_BYTES + 1024));
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&huge)).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn phase2_direct_manipulation_patch_delete_and_undo_redo_lifecycle() {
        let s = spawn_test_studio().await;

        // Empty undo/redo returns 409 Conflict
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Create element -> undo_depth == 1
        let create_body =
            r#"{"id":2901,"category":"Column","x_m":1.0,"y_m":2.0,"z_m":0.0,"length_x_m":0.5,"width_y_m":0.5,"height_z_m":3.2}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(create_body)).await;
        assert_eq!(st, StatusCode::CREATED);

        // RBAC: Viewer and Reviewer denied on PATCH, DELETE, undo, redo
        let patch_body = r#"{"x_m":3.5,"y_m":4.25,"length_x_m":0.8,"height_z_m":3.6}"#;
        for tok in [&s.viewer_tok, &s.reviewer_tok] {
            let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2901", Some(tok), Some(patch_body)).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::DELETE, "/api/studio/elements/2901", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
        }

        // Adversarial PATCH/DELETE: unknown id -> 404, invalid dims -> 400
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/999999", Some(&s.editor_tok), Some(patch_body)).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _, _) = http_call(s.addr, Method::DELETE, "/api/studio/elements/999999", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2901", Some(&s.editor_tok), Some(r#"{"length_x_m":-1.0}"#)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2901", Some(&s.editor_tok), Some(r#"{"x_m":99999.0}"#)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Editor PATCH moves and resizes element 2901
        let (st, _, p_body) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2901", Some(&s.editor_tok), Some(patch_body)).await;
        assert_eq!(st, StatusCode::OK);
        let patched: SceneElementDto = serde_json::from_slice(&p_body).unwrap();
        assert_eq!(patched.id, 2901);
        assert!((patched.bbox_min_m[0] - 3.5).abs() < 1e-4);
        assert!((patched.bbox_min_m[1] - 4.25).abs() < 1e-4);
        assert!((patched.bbox_max_m[0] - 4.3).abs() < 1e-4);
        assert!((patched.bbox_max_m[2] - 3.6).abs() < 1e-4);

        // Editor DELETE removes element 2901
        let (st, _, d_body) = http_call(s.addr, Method::DELETE, "/api/studio/elements/2901", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let deleted: DeleteElementResponse = serde_json::from_slice(&d_body).unwrap();
        assert_eq!(deleted.deleted_id, 2901);
        assert_eq!(deleted.undo_depth, 3);

        // Confirm element 2901 absent from scene
        let (_, _, sc_body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let scene: StudioSceneResponse = serde_json::from_slice(&sc_body).unwrap();
        assert!(!scene.elements.iter().any(|e| e.id == 2901));
        assert_eq!(scene.undo_depth, 3);
        assert_eq!(scene.redo_depth, 0);

        // Undo #1 restores deleted element 2901 at patched coordinates
        let (st, _, u1_body) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let u1: UndoRedoResponse = serde_json::from_slice(&u1_body).unwrap();
        assert_eq!(u1.element_id, 2901);
        assert_eq!(u1.undo_depth, 2);
        assert_eq!(u1.redo_depth, 1);

        // Undo #2 reverts PATCH back to original (1.0, 2.0, 0.0)
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, sc2_body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let scene2: StudioSceneResponse = serde_json::from_slice(&sc2_body).unwrap();
        let restored = scene2.elements.iter().find(|e| e.id == 2901).unwrap();
        assert!((restored.bbox_min_m[0] - 1.0).abs() < 1e-4);

        // Undo #3 reverts CREATE
        let (st, _, u3_body) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let u3: UndoRedoResponse = serde_json::from_slice(&u3_body).unwrap();
        assert_eq!(u3.undo_depth, 0);
        assert_eq!(u3.redo_depth, 3);

        // Redo x2 reapplies CREATE and PATCH -> element back at x=3.5
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, r2_body) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let r2: UndoRedoResponse = serde_json::from_slice(&r2_body).unwrap();
        assert_eq!(r2.undo_depth, 2);
        assert_eq!(r2.redo_depth, 1);
        let (_, _, sc3_body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let scene3: StudioSceneResponse = serde_json::from_slice(&sc3_body).unwrap();
        let redone = scene3.elements.iter().find(|e| e.id == 2901).unwrap();
        assert!((redone.bbox_min_m[0] - 3.5).abs() < 1e-4);

        // PATCH max-coord overflow (x_m + length_x_m > MAX_COORD_M) -> 400
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2901", Some(&s.editor_tok), Some(r#"{"x_m":9999.0,"length_x_m":10.0}"#))
                .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Sync to cloud -> el-2901 is present in cloud project
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let cloud_before = s.state.workshare.store.load_project(DEFAULT_STUDIO_PROJECT_ID).unwrap();
        assert!(cloud_before.elements.contains_key("el-2901"));

        // Redo 3rd action (DELETE) removes #2901 again, and cloud sync propagates deletion!
        let (st, _, r3_body) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let r3: UndoRedoResponse = serde_json::from_slice(&r3_body).unwrap();
        assert_eq!(r3.redo_depth, 0);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let cloud_after = s.state.workshare.store.load_project(DEFAULT_STUDIO_PROJECT_ID).unwrap();
        assert!(!cloud_after.elements.contains_key("el-2901"), "cloud sync must propagate deleted elements");

        // Undo DELETE then create a new element -> redo stack must be cleared (409)
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let create_2902 =
            r#"{"id":2902,"category":"Wall","x_m":1.0,"y_m":1.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(create_2902)).await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Active collaborator workset lock enforcement: studio-admin borrows Architecture -> studio-editor gets 409
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "Architecture", now, 300).unwrap();
        let create_2903 =
            r#"{"id":2903,"category":"Wall","x_m":1.0,"y_m":1.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(create_2903)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2902", Some(&s.editor_tok), Some(r#"{"x_m":2.0}"#)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(s.addr, Method::DELETE, "/api/studio/elements/2902", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::CONFLICT);
        // Releasing lease allows studio-editor to undo & redo again
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "Architecture", false, now).unwrap();
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn phase2_section_box_clipping_planes_api_and_aabb_slicing() {
        // Pure AABB slicing math & NaN/Inf fail-closed unit tests
        let disabled = StudioSectionBox::default();
        assert_eq!(disabled.clip_aabb([0.0, 0.0, 0.0], [10.0, 8.0, 4.0]), Some(([0.0, 0.0, 0.0], [10.0, 8.0, 4.0])));

        let active = StudioSectionBox { enabled: true, min_m: [2.0, 1.0, 0.5], max_m: [8.0, 7.0, 3.0] };
        assert_eq!(active.clip_aabb([0.0, 0.0, 0.0], [10.0, 8.0, 4.0]), Some(([2.0, 1.0, 0.5], [8.0, 7.0, 3.0])));
        assert_eq!(active.clip_aabb([-5.0, -5.0, 0.0], [1.0, 1.0, 2.0]), None);
        assert_eq!(active.clip_aabb([f64::NAN, 0.0, 0.0], [10.0, 8.0, 4.0]), None);
        assert_eq!(active.clip_aabb([0.0, 0.0, 0.0], [f64::INFINITY, 8.0, 4.0]), None);
        assert!(StudioSectionBox { enabled: true, min_m: [f64::NAN, 0.0, 0.0], max_m: [5.0, 5.0, 5.0] }.validate().is_err());
        assert!(validate_coord("x", f64::NAN).is_err());
        assert!(validate_coord("x", f64::NEG_INFINITY).is_err());
        assert!(validate_dim("d", f64::INFINITY).is_err());
        assert!(active.contains_point([5.0, 4.0, 1.5]));
        assert!(!active.contains_point([1.9, 4.0, 1.5]));
        assert!(!active.contains_point([f64::NAN, 4.0, 1.5]));

        let s = spawn_test_studio().await;
        let (st, _, body) = http_call(s.addr, Method::GET, "/api/studio/section-box", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let initial: StudioSectionBox = serde_json::from_slice(&body).unwrap();
        assert!(!initial.enabled);

        // Viewer and Reviewer denied on PUT
        let update_body = r#"{"enabled":true,"min_m":[1.0,1.0,0.0],"max_m":[9.0,7.0,2.8]}"#;
        for tok in [&s.viewer_tok, &s.reviewer_tok] {
            let (st, _, _) = http_call(s.addr, Method::PUT, "/api/studio/section-box", Some(tok), Some(update_body)).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
        }

        // Invalid min >= max or out-of-bounds -> 400
        let (st, _, _) = http_call(
            s.addr,
            Method::PUT,
            "/api/studio/section-box",
            Some(&s.editor_tok),
            Some(r#"{"enabled":true,"min_m":[5.0,1.0,0.0],"max_m":[5.0,7.0,3.0]}"#),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = http_call(
            s.addr,
            Method::PUT,
            "/api/studio/section-box",
            Some(&s.editor_tok),
            Some(r#"{"enabled":true,"min_m":[-20000.0,1.0,0.0],"max_m":[5.0,7.0,3.0]}"#),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Editor updates section box -> persisted and echoed in /api/studio/scene
        let (st, _, put_body) = http_call(s.addr, Method::PUT, "/api/studio/section-box", Some(&s.editor_tok), Some(update_body)).await;
        assert_eq!(st, StatusCode::OK);
        let updated: StudioSectionBox = serde_json::from_slice(&put_body).unwrap();
        assert!(updated.enabled);
        assert!((updated.max_m[2] - 2.8).abs() < 1e-6);

        let (_, _, sc_body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let scene: StudioSceneResponse = serde_json::from_slice(&sc_body).unwrap();
        assert!(scene.section_box.enabled);
        assert!((scene.section_box.max_m[2] - 2.8).abs() < 1e-6);
    }

    #[tokio::test]
    async fn phase2_realtime_ws_presence_workset_cursors_and_ticket_security() {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::{Error as WsError, client::IntoClientRequest};

        let s = spawn_test_studio().await;
        let outsider_tok = s.state.workshare.auth.issue_jwt("outsider-user", 3600, unix_now_s(), None).unwrap();
        let wrong_scope_tok =
            s.state.workshare.auth.issue_jwt("studio-editor", 3600, unix_now_s(), Some(vec!["other-project".to_string()])).unwrap();

        // Unauth 401, wrong-scope 403, and non-member 403 across Phase 2 endpoints
        for (method, path, body) in [
            (Method::GET, "/api/studio/section-box", None),
            (Method::GET, "/api/studio/collaboration", None),
            (Method::POST, "/api/studio/ws-ticket", None),
            (Method::POST, "/api/studio/presence", Some(r#"{"ttl_s":60}"#)),
            (Method::POST, "/api/studio/undo", None),
            (Method::POST, "/api/studio/redo", None),
        ] {
            let (st, _, _) = http_call(s.addr, method.clone(), path, None, body).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path} must require auth");
            let (st, _, _) = http_call(s.addr, method.clone(), path, Some(&outsider_tok), body).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path} must reject non-member");
            let (st, _, _) = http_call(s.addr, method, path, Some(&wrong_scope_tok), body).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{path} must reject wrong scope");
        }

        // Unauthenticated WS upgrade rejected with exact HTTP 401
        let unauth_url = format!("ws://{}/api/studio/ws", s.addr);
        match tokio_tungstenite::connect_async(&unauth_url).await {
            Err(WsError::Http(resp)) => assert_eq!(resp.status(), StatusCode::UNAUTHORIZED),
            other => panic!("expected HTTP 401 on unauth ws, got {other:?}"),
        }

        // Bogus ticket rejected with exact HTTP 401
        let bogus_url = format!("ws://{}/api/studio/ws?ticket=deadbeef0000", s.addr);
        match tokio_tungstenite::connect_async(&bogus_url).await {
            Err(WsError::Http(resp)) => assert_eq!(resp.status(), StatusCode::UNAUTHORIZED),
            other => panic!("expected HTTP 401 on bogus ticket, got {other:?}"),
        }

        // Expired ticket rejected with exact HTTP 401
        let expired_tok = "expired_ticket_test_token_0000000000000000000000";
        {
            let mut tickets = s.state.ws_tickets.write().unwrap();
            tickets.insert(
                sha256_hex(expired_tok.as_bytes()),
                WsTicketEntry { user: "studio-viewer".to_string(), expires_at_s: unix_now_s().saturating_sub(5) },
            );
        }
        let expired_url = format!("ws://{}/api/studio/ws?ticket={expired_tok}", s.addr);
        match tokio_tungstenite::connect_async(&expired_url).await {
            Err(WsError::Http(resp)) => assert_eq!(resp.status(), StatusCode::UNAUTHORIZED),
            other => panic!("expected HTTP 401 on expired ticket, got {other:?}"),
        }

        // Pre-upgrade membership revocation rejected with exact HTTP 403
        let revoked_tok = "revoked_member_ticket_token_00000000000000000000";
        {
            let mut tickets = s.state.ws_tickets.write().unwrap();
            tickets.insert(
                sha256_hex(revoked_tok.as_bytes()),
                WsTicketEntry { user: "removed-member".to_string(), expires_at_s: unix_now_s().saturating_add(60) },
            );
        }
        let revoked_url = format!("ws://{}/api/studio/ws?ticket={revoked_tok}", s.addr);
        match tokio_tungstenite::connect_async(&revoked_url).await {
            Err(WsError::Http(resp)) => assert_eq!(resp.status(), StatusCode::FORBIDDEN),
            other => panic!("expected HTTP 403 on revoked member ticket, got {other:?}"),
        }

        // Direct Authorization: Bearer WS upgrade succeeds
        let mut bearer_req = unauth_url.clone().into_client_request().unwrap();
        bearer_req.headers_mut().insert("Authorization", format!("Bearer {}", s.viewer_tok).parse().unwrap());
        let (mut bearer_ws, _) = tokio_tungstenite::connect_async(bearer_req).await.expect("direct bearer ws connect");

        // Mint single-use opaque WS ticket as viewer: exact 48 hex chars, hashed at rest
        let (st, _, t_body) = http_call(s.addr, Method::POST, "/api/studio/ws-ticket", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let ticket_resp: StudioWsTicketResponse = serde_json::from_slice(&t_body).unwrap();
        assert_eq!(ticket_resp.ticket.len(), 48);
        assert_eq!(ticket_resp.expires_in_s, WS_TICKET_TTL_S);
        {
            let tickets = s.state.ws_tickets.read().unwrap();
            assert!(!tickets.contains_key(&ticket_resp.ticket), "plaintext ticket must not be stored");
            assert!(tickets.contains_key(&sha256_hex(ticket_resp.ticket.as_bytes())));
        }

        // Connect live WebSocket using ticket
        let ws_url = format!("ws://{}/api/studio/ws?ticket={}", s.addr, ticket_resp.ticket);
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.expect("ws connect with valid ticket");

        // Replaying the same single-use ticket fails closed with exact HTTP 401
        match tokio_tungstenite::connect_async(&ws_url).await {
            Err(WsError::Http(resp)) => assert_eq!(resp.status(), StatusCode::UNAUTHORIZED),
            other => panic!("expected HTTP 401 on replayed ticket, got {other:?}"),
        }

        // Presence validation: ttl_s bounds, invalid labels, Viewer denied (403), Reviewer allowed (200)
        for bad_body in [
            r#"{"active_workset":"MEP","cursor_m":[99999.0,0.0,0.0],"ttl_s":60}"#,
            r#"{"active_workset":"MEP","ttl_s":9}"#,
            r#"{"active_workset":"MEP","ttl_s":601}"#,
            r#"{"active_workset":"   ","ttl_s":60}"#,
            r#"{"active_view":"bad\nview","ttl_s":60}"#,
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/presence", Some(&s.editor_tok), Some(bad_body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_body}");
        }
        let (st, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/presence",
            Some(&s.viewer_tok),
            Some(r#"{"active_workset":"Architecture","active_view":"Plan","ttl_s":10}"#),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/presence",
            Some(&s.reviewer_tok),
            Some(r#"{"active_workset":"Architecture","active_view":"Plan","ttl_s":10}"#),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), ws_stream.next()).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), bearer_ws.next()).await;

        // Editor borrows MEP workset and posts 3D presence cursor with max ttl_s=600
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", now, 300).unwrap();
        let presence_body =
            r#"{"active_workset":"MEP","active_view":"3D Isometric","selected_element_id":2012,"cursor_m":[4.5,3.2,2.7],"ttl_s":600}"#;
        let (st, _, c_body) = http_call(s.addr, Method::POST, "/api/studio/presence", Some(&s.editor_tok), Some(presence_body)).await;
        assert_eq!(st, StatusCode::OK);
        let collab: StudioCollaborationSnapshot = serde_json::from_slice(&c_body).unwrap();
        assert!(collab.presence.iter().any(|p| p.user == "studio-editor" && p.selected_element_id == Some(2012)));
        assert!(collab.workset_locks.iter().any(|l| l.workset == "MEP" && l.owner.as_deref() == Some("studio-editor")));

        // Direct GET /api/studio/collaboration as Viewer returns live presence + active workset locks
        let (st, _, g_body) = http_call(s.addr, Method::GET, "/api/studio/collaboration", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let got_collab: StudioCollaborationSnapshot = serde_json::from_slice(&g_body).unwrap();
        assert!(got_collab.presence.iter().any(|p| p.user == "studio-editor" && p.cursor_m == Some([4.5, 3.2, 2.7])));
        assert!(got_collab.workset_locks.iter().any(|l| l.workset == "MEP" && l.owner.as_deref() == Some("studio-editor")));

        async fn recv_event(
            stream: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
        ) -> StudioWsEvent {
            use futures_util::StreamExt;
            let msg = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
                .await
                .expect("ws timeout")
                .expect("ws item")
                .expect("ws ok");
            serde_json::from_str::<StudioWsEvent>(msg.to_text().unwrap()).unwrap()
        }

        // 1. presence_updated
        let ev1 = recv_event(&mut ws_stream).await;
        assert_eq!(ev1.event_type, "presence_updated");
        assert_eq!(ev1.actor, "studio-editor");

        // 2. section_box_updated
        let sb_body = r#"{"enabled":true,"min_m":[0.0,0.0,0.0],"max_m":[5.0,5.0,3.0]}"#;
        let (st, _, _) = http_call(s.addr, Method::PUT, "/api/studio/section-box", Some(&s.editor_tok), Some(sb_body)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(recv_event(&mut ws_stream).await.event_type, "section_box_updated");

        // 3. element_created
        let create_body =
            r#"{"id":2950,"category":"Wall","x_m":1.0,"y_m":1.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(create_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(recv_event(&mut ws_stream).await.event_type, "element_created");

        // 4. element_updated
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2950", Some(&s.editor_tok), Some(r#"{"x_m":2.0}"#)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(recv_event(&mut ws_stream).await.event_type, "element_updated");

        // 5. element_deleted
        let (st, _, _) = http_call(s.addr, Method::DELETE, "/api/studio/elements/2950", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(recv_event(&mut ws_stream).await.event_type, "element_deleted");

        // 6. scene_changed (undo)
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let ev_undo = recv_event(&mut ws_stream).await;
        assert_eq!(ev_undo.event_type, "scene_changed");
        assert_eq!(ev_undo.detail.as_deref(), Some("undo"));

        // 7. cloud_synced
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(recv_event(&mut ws_stream).await.event_type, "cloud_synced");

        // 8. resync_required on broadcast lag (> STUDIO_EVENT_BUS_CAPACITY emitted while unread)
        for i in 0..(STUDIO_EVENT_BUS_CAPACITY + 16) {
            s.state.emit_studio_event("presence_updated", "burst-bot", Some(i as u32), None);
        }
        let mut saw_resync = false;
        for _ in 0..8 {
            let ev = recv_event(&mut bearer_ws).await;
            if ev.event_type == "resync_required" {
                saw_resync = true;
                break;
            }
        }
        assert!(saw_resync, "lagged WebSocket subscriber must receive resync_required");
    }

    #[tokio::test]
    async fn phase3_live_ifc_and_rvt_file_import_undo_redo_and_workset_guards() {
        let s = spawn_test_studio().await;

        // Grab live IFC4 and RVT files produced by our own dual-engine showcase
        let (st, _, ifc_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(ifc_bytes.starts_with(b"ISO-10303-21;"));

        let (st, _, rvt_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(rvt_bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]));

        // Helper for raw binary POST with optional bearer token
        async fn post_bytes(addr: std::net::SocketAddr, uri: &str, token: Option<&str>, bytes: Vec<u8>) -> (StatusCode, Vec<u8>) {
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.unwrap();
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let mut req = Request::builder().method(Method::POST).uri(uri).header(header::HOST, "localhost");
            if let Some(t) = token {
                req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
            }
            req = req.header(header::CONTENT_TYPE, "application/octet-stream");
            let req = req.body(Body::from(bytes)).unwrap();
            let res = sender.send_request(req).await.unwrap();
            let status = res.status();
            let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
            (status, body)
        }

        // Viewer is denied (403) and unauthenticated is denied (401)
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", None, rvt_bytes.clone()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", Some(&s.viewer_tok), rvt_bytes.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Corrupted / empty / truncated / invalid mode / oversized payloads fail closed
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", Some(&s.editor_tok), Vec::new()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", Some(&s.editor_tok), b"short".to_vec()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/ifc", Some(&s.editor_tok), Vec::new()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", Some(&s.editor_tok), b"not-a-rvt".to_vec()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/ifc", Some(&s.editor_tok), b"garbage-ifc".to_vec()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt?mode=destroy", Some(&s.editor_tok), rvt_bytes.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Oversized (> 4 MiB) payload rejected with 413 at both HTTP router and StudioState layers
        let oversized = vec![b'A'; MAX_IMPORT_BYTES + 1];
        let (st, _) = post_bytes(s.addr, "/api/studio/import/ifc", Some(&s.editor_tok), oversized.clone()).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt", Some(&s.editor_tok), oversized.clone()).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
        let direct_err = s.state.import_file_bytes("ifc", "merge", "big.ifc", "studio-editor", &oversized).unwrap_err();
        assert_eq!(direct_err.0, StatusCode::PAYLOAD_TOO_LARGE);

        // Baseline element count
        let (st, _, b0) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let scene0: StudioSceneResponse = serde_json::from_slice(&b0).unwrap();
        let initial_count = scene0.elements.len();
        assert!(initial_count >= 10);

        // Active collaborator workset lock blocks merge import touching that workset (409 Conflict)
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "Architecture", now, 300).unwrap();
        let (st, _) = post_bytes(s.addr, "/api/studio/import/rvt?mode=merge", Some(&s.editor_tok), rvt_bytes.clone()).await;
        assert_eq!(st, StatusCode::CONFLICT);
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "Architecture", false, now).unwrap();

        // Active collaborator workset lock on MEP blocks replace mode even if incoming IFC only touches Architecture
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "MEP", now, 300).unwrap();
        let (st, _) = post_bytes(s.addr, "/api/studio/import/ifc?mode=replace", Some(&s.editor_tok), ifc_bytes.clone()).await;
        assert_eq!(st, StatusCode::CONFLICT);
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "MEP", false, now).unwrap();
        let (st, _, b_after_conflict) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let scene_after_conflict: StudioSceneResponse = serde_json::from_slice(&b_after_conflict).unwrap();
        assert_eq!(scene_after_conflict.elements.len(), initial_count);

        // Subscribe to Studio event bus to verify model_imported broadcast
        let mut ws_rx = s.state.studio_events.subscribe();

        // Live .rvt import (merge mode) succeeds, adds placed elements, and supports atomic Undo/Redo
        let (st, rvt_res_bytes) =
            post_bytes(s.addr, "/api/studio/import/rvt?mode=merge&filename=model.rvt", Some(&s.editor_tok), rvt_bytes.clone()).await;
        assert_eq!(st, StatusCode::OK, "rvt import failed: {}", String::from_utf8_lossy(&rvt_res_bytes));
        let rvt_res: StudioImportResponse = serde_json::from_slice(&rvt_res_bytes).unwrap();
        assert_eq!(rvt_res.format, "rvt");
        assert_eq!(rvt_res.mode, "merge");
        assert!(rvt_res.imported_count >= 10, "expected >=10 imported RVT elements, got {}", rvt_res.imported_count);
        assert_eq!(rvt_res.total_elements, initial_count + rvt_res.imported_count);
        assert_eq!(rvt_res.undo_depth, 1);

        let evt = ws_rx.recv().await.unwrap();
        assert_eq!(evt.event_type, "model_imported");
        assert_eq!(evt.actor, "studio-editor");

        // Atomic Undo reverts the entire imported batch in one step
        let (st, _, undo_b) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let undo_res: UndoRedoResponse = serde_json::from_slice(&undo_b).unwrap();
        assert_eq!(undo_res.scene_element_count, initial_count);

        // Atomic Redo reapplies the imported batch
        let (st, _, redo_b) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let redo_res: UndoRedoResponse = serde_json::from_slice(&redo_b).unwrap();
        assert_eq!(redo_res.scene_element_count, initial_count + rvt_res.imported_count);

        // Snapshot full pre-replace scene (id, category, bbox_min_m, bbox_max_m) before replace-mode IFC import
        let (st, _, pre_replace_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let pre_replace_scene: StudioSceneResponse = serde_json::from_slice(&pre_replace_b).unwrap();
        let pre_replace_snapshot: Vec<(u32, String, [f64; 3], [f64; 3])> =
            pre_replace_scene.elements.iter().map(|e| (e.id, e.category.clone(), e.bbox_min_m, e.bbox_max_m)).collect();

        // Live .ifc import (replace mode) replaces scene with monotonic non-colliding IDs and Undo restores exact scene
        let (st, ifc_res_bytes) =
            post_bytes(s.addr, "/api/studio/import/ifc?mode=replace&filename=tower.ifc", Some(&s.editor_tok), ifc_bytes).await;
        assert_eq!(st, StatusCode::OK, "ifc import failed: {}", String::from_utf8_lossy(&ifc_res_bytes));
        let ifc_res: StudioImportResponse = serde_json::from_slice(&ifc_res_bytes).unwrap();
        assert_eq!(ifc_res.format, "ifc");
        assert_eq!(ifc_res.mode, "replace");
        assert!(ifc_res.imported_count > 0, "expected >0 imported IFC elements");
        assert_eq!(ifc_res.total_elements, ifc_res.imported_count);

        // Verify monotonic ID allocation on replace (no reuse of replaced element IDs)
        let (st, _, post_replace_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let post_replace_scene: StudioSceneResponse = serde_json::from_slice(&post_replace_b).unwrap();
        let max_pre_id = pre_replace_snapshot.iter().map(|(id, _, _, _)| *id).max().unwrap_or(2000);
        assert!(post_replace_scene.elements.iter().all(|e| e.id > max_pre_id));

        // Undo of replace restores exact pre-replace elements (IDs, categories, and bounding boxes)
        let (st, _, undo_b2) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let undo_res2: UndoRedoResponse = serde_json::from_slice(&undo_b2).unwrap();
        assert_eq!(undo_res2.scene_element_count, initial_count + rvt_res.imported_count);

        let (st, _, restored_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let restored_scene: StudioSceneResponse = serde_json::from_slice(&restored_b).unwrap();
        let restored_snapshot: Vec<(u32, String, [f64; 3], [f64; 3])> =
            restored_scene.elements.iter().map(|e| (e.id, e.category.clone(), e.bbox_min_m, e.bbox_max_m)).collect();
        assert_eq!(restored_snapshot, pre_replace_snapshot);

        // Unit guards: StructuralColumn/StructuralFoundation -> Structure workset, sanitize_box_m bounds, and NaN rejection
        assert_eq!(workset_for_category(CategoryId::StructuralColumn), "Structure");
        assert_eq!(workset_for_category(CategoryId::StructuralFoundation), "Structure");
        assert!(sanitize_box_m([0.0, 0.0, 0.0], [MAX_DIM_M + 1.0, 1.0, 1.0]).is_none());
        let edge_box = sanitize_box_m([MAX_COORD_M, 0.0, 0.0], [MAX_COORD_M, 1.0, 1.0]).unwrap();
        assert!(edge_box.max[0] > edge_box.min[0]);
        assert!(sanitize_box_m([f64::NAN, 0.0, 0.0], [1.0, 1.0, 1.0]).is_none());
        assert!(
            polygon_bounds_m(&[
                bimcraft_core::geom::P2(0.0, 0.0),
                bimcraft_core::geom::P2(1000.0, f64::NAN),
                bimcraft_core::geom::P2(1000.0, 1000.0),
            ])
            .is_none()
        );
    }

    #[test]
    fn phase3_html_and_js_expose_3d_transform_gizmos_and_file_import_under_strict_csp() {
        assert!(STUDIO_APP_HTML.contains("id=\"btn-import-file\""));
        assert!(STUDIO_APP_HTML.contains("id=\"import-file-input\""));
        assert!(STUDIO_APP_HTML.contains("id=\"import-mode\""));
        assert!(STUDIO_APP_JS.contains("drawTransformGizmo"));
        assert!(STUDIO_APP_JS.contains("hitTestGizmoHandle"));
        assert!(STUDIO_APP_JS.contains("/api/studio/import/"));
        assert!(STUDIO_APP_JS.contains("denom >= 36"));
        assert!(STUDIO_APP_JS.contains("file.size > 4 * 1024 * 1024"));
        assert!(STUDIO_APP_JS.contains("cancelActiveDrag"));
        for forbidden_html in ["onclick=", "onchange=", "oninput=", "ondrop=", "<script>"] {
            assert!(!STUDIO_APP_HTML.contains(forbidden_html), "forbidden inline HTML construct: {forbidden_html}");
        }
        for forbidden_js in ["innerHTML", "outerHTML", "eval(", "document.write"] {
            assert!(!STUDIO_APP_JS.contains(forbidden_js), "forbidden JS sink: {forbidden_js}");
        }
    }

    #[tokio::test]
    async fn phase4_bcf_pins_crud_rbac_validation_and_ws_events() {
        let s = spawn_test_studio().await;
        let mut rx = s.state.studio_events.subscribe();

        // Unauthenticated requests -> 401 across all Phase 4 BCF routes
        let sample_create = serde_json::json!({
            "title": "Unauth Clash",
            "pin_m": [5.0, 4.0, 2.75],
            "element_ids": ["el-2010"]
        })
        .to_string();
        let sample_trans = serde_json::json!({ "status": "resolved", "note": "fixed" }).to_string();
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/bcf/pins", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins", None, Some(&sample_create)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins/issue-1/transition", None, Some(&sample_trans)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Non-member & wrong-scope tokens -> 403
        for tok in [&s.outsider_tok, &s.wrong_scope_tok] {
            let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/bcf/pins", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins", Some(tok), Some(&sample_create)).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
        }

        // Viewer can list seeded BCF pins
        let (st, _, list_b) = http_call(s.addr, Method::GET, "/api/studio/bcf/pins", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let initial_pins: Vec<StudioBcfPinDto> = serde_json::from_slice(&list_b).unwrap();
        assert!(!initial_pins.is_empty(), "expected seeded showcase BCF pin");

        // Viewer cannot create a BCF pin (403)
        let bad_create = serde_json::json!({
            "title": "Viewer Clash",
            "pin_m": [5.0, 4.0, 2.75],
            "element_ids": ["el-2010", "el-2012"]
        })
        .to_string();
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins", Some(&s.viewer_tok), Some(&bad_create)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Validation guards: empty/oversized title, control chars, oversized desc, out-of-range pin/camera,
        // identical camera_position_m, >32 / empty / oversized / control-char element_ids
        let over_title = "T".repeat(MAX_BCF_TITLE_LEN + 1);
        let over_desc = "D".repeat(MAX_BCF_DESC_LEN + 1);
        let over_el = "e".repeat(65);
        for invalid in [
            serde_json::json!({ "title": "   ", "pin_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": over_title, "pin_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": "Bad\x07Title", "pin_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": "Over desc", "description": over_desc, "pin_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": "Ctrl desc", "description": "ok\x00bad", "pin_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": "Out of bounds", "pin_m": [20000.0, 0.0, 0.0] }),
            serde_json::json!({ "title": "Out of bounds cam", "pin_m": [1.0, 2.0, 3.0], "camera_position_m": [25000.0, 0.0, 0.0] }),
            serde_json::json!({ "title": "Same cam", "pin_m": [1.0, 2.0, 3.0], "camera_position_m": [1.0, 2.0, 3.0] }),
            serde_json::json!({ "title": "Empty el", "pin_m": [1.0, 2.0, 3.0], "element_ids": ["   "] }),
            serde_json::json!({ "title": "Over el", "pin_m": [1.0, 2.0, 3.0], "element_ids": [over_el] }),
            serde_json::json!({ "title": "Ctrl el", "pin_m": [1.0, 2.0, 3.0], "element_ids": ["el-\x07"] }),
            serde_json::json!({
                "title": "Too many elements",
                "pin_m": [1.0, 2.0, 3.0],
                "element_ids": (0..33).map(|i| format!("el-{i}")).collect::<Vec<_>>()
            }),
        ] {
            let body = invalid.to_string();
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins", Some(&s.reviewer_tok), Some(&body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for invalid payload: {invalid}");
        }

        // Reviewer (minimum required role) creates a 3D BCF clash pin -> 201 Created + WS event
        let create_req = serde_json::json!({
            "title": "Beam 2010 / Pipe 2012 Clearance",
            "description": "Reroute chilled water pipe 150mm below beam soffit.",
            "kind": "clash",
            "priority": "critical",
            "element_ids": ["el-2010", "el-2012", "el-2010"],
            "pin_m": [5.08, 4.0, 2.78],
            "camera_position_m": [9.0, 0.5, 5.2]
        })
        .to_string();
        let (st, _, created_b) = http_call(s.addr, Method::POST, "/api/studio/bcf/pins", Some(&s.reviewer_tok), Some(&create_req)).await;
        assert_eq!(st, StatusCode::CREATED, "create pin failed: {}", String::from_utf8_lossy(&created_b));
        let created: StudioBcfPinDto = serde_json::from_slice(&created_b).unwrap();
        assert_eq!(created.title, "Beam 2010 / Pipe 2012 Clearance");
        assert_eq!(created.kind, IssueKind::Clash);
        assert_eq!(created.priority, IssuePriority::Critical);
        assert_eq!(created.status, IssueStatus::Open);
        assert_eq!(created.element_ids, vec!["el-2010".to_string(), "el-2012".to_string()]);
        assert_eq!(created.pin_m, [5.08, 4.0, 2.78]);
        assert_eq!(created.camera_position_m, Some([9.0, 0.5, 5.2]));

        let ev = rx.try_recv().expect("expected bcf_pin_created WS event");
        assert_eq!(ev.event_type, "bcf_pin_created");
        assert_eq!(ev.detail.as_deref(), Some(created.id.as_str()));

        // Viewer cannot transition pin (403); invalid id & oversized/control-char note -> 400; unknown id -> 404
        let trans_body = serde_json::json!({ "status": "resolved", "note": "Pipe lowered" }).to_string();
        let (st, _, _) = http_call(
            s.addr,
            Method::POST,
            &format!("/api/studio/bcf/pins/{}/transition", created.id),
            Some(&s.viewer_tok),
            Some(&trans_body),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        let over_id = "x".repeat(65);
        let (st, _, _) = http_call(
            s.addr,
            Method::POST,
            &format!("/api/studio/bcf/pins/{over_id}/transition"),
            Some(&s.reviewer_tok),
            Some(&trans_body),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        for bad_note in ["N".repeat(MAX_BCF_NOTE_LEN + 1), "bad\x07note".to_string()] {
            let bad_trans = serde_json::json!({ "status": "resolved", "note": bad_note }).to_string();
            let (st, _, _) = http_call(
                s.addr,
                Method::POST,
                &format!("/api/studio/bcf/pins/{}/transition", created.id),
                Some(&s.reviewer_tok),
                Some(&bad_trans),
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST);
        }

        let (st, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/bcf/pins/nonexistent-pin/transition", Some(&s.reviewer_tok), Some(&trans_body))
                .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Reviewer resolves pin -> 200 OK + WS event
        let (st, _, trans_b) = http_call(
            s.addr,
            Method::POST,
            &format!("/api/studio/bcf/pins/{}/transition", created.id),
            Some(&s.reviewer_tok),
            Some(&trans_body),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "transition failed: {}", String::from_utf8_lossy(&trans_b));
        let resolved: StudioBcfPinDto = serde_json::from_slice(&trans_b).unwrap();
        assert_eq!(resolved.status, IssueStatus::Resolved);

        let ev2 = rx.try_recv().expect("expected bcf_pin_updated WS event");
        assert_eq!(ev2.event_type, "bcf_pin_updated");

        // List pins now reflects the new pin with Resolved status
        let (st, _, list_b2) = http_call(s.addr, Method::GET, "/api/studio/bcf/pins", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let all_pins: Vec<StudioBcfPinDto> = serde_json::from_slice(&list_b2).unwrap();
        assert_eq!(all_pins.len(), initial_pins.len() + 1);
        let found = all_pins.iter().find(|p| p.id == created.id).unwrap();
        assert_eq!(found.status, IssueStatus::Resolved);
    }

    #[test]
    fn phase4_bcf_pin_viewpoint_and_error_mapping_guards() {
        assert_eq!(build_pin_viewpoint([f64::NAN, 0.0, 0.0], None).unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(build_pin_viewpoint([0.0, f64::INFINITY, 0.0], None).unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(build_pin_viewpoint([1.0, 2.0, 3.0], Some([f64::NEG_INFINITY, 0.0, 0.0])).unwrap_err().0, StatusCode::BAD_REQUEST);

        assert_eq!(map_workshare_error(WorkshareError::Unauthenticated("expired".into())).0, StatusCode::UNAUTHORIZED);
        assert_eq!(map_workshare_error(WorkshareError::Unauthorized { user: "u".into(), action: "edit" }).0, StatusCode::FORBIDDEN);
        assert_eq!(map_workshare_error(WorkshareError::ProjectNotFound("p".into())).0, StatusCode::NOT_FOUND);
        assert_eq!(map_workshare_error(WorkshareError::WorksetNotFound("w".into())).0, StatusCode::NOT_FOUND);
        assert_eq!(map_workshare_error(WorkshareError::SnapshotNotFound("s".into())).0, StatusCode::NOT_FOUND);
        assert_eq!(map_workshare_error(WorkshareError::ProjectAlreadyExists("p".into())).0, StatusCode::CONFLICT);
        assert_eq!(
            map_workshare_error(WorkshareError::WorksetLocked { workset: "w".into(), owner: "a".into(), expires_at_s: 1 }).0,
            StatusCode::CONFLICT
        );
        assert_eq!(map_workshare_error(WorkshareError::InvalidInput("bad".into())).0, StatusCode::BAD_REQUEST);
        let (st, msg) = map_workshare_error(WorkshareError::Persistence("sqlite error at /secret/path.db".into()));
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(msg, "internal storage error");
        assert!(!msg.contains("/secret/path.db"));
    }

    #[test]
    fn phase4_ui_webgl2_split_views_snap_and_bcf_static_contract() {
        // WebGL2 shaded 3D canvas + HUD overlay + render mode toggle
        assert!(STUDIO_APP_HTML.contains("id=\"viewport-gl\""));
        assert!(STUDIO_APP_HTML.contains("id=\"btn-toggle-render\""));
        assert!(STUDIO_APP_JS.contains("getContext('webgl2'"));
        assert!(STUDIO_APP_JS.contains("DEPTH_TEST"));
        assert!(STUDIO_APP_JS.contains("webglcontextlost"));
        assert!(STUDIO_APP_JS.contains("webglcontextrestored"));

        // Synchronized Plan / Section / Elevation split views
        assert!(STUDIO_APP_HTML.contains("id=\"btn-split-view\""));
        assert!(STUDIO_APP_HTML.contains("id=\"view-plan\""));
        assert!(STUDIO_APP_HTML.contains("id=\"view-section\""));
        assert!(STUDIO_APP_HTML.contains("id=\"view-elev\""));
        assert!(STUDIO_APP_JS.contains("renderOrthoViews"));

        // Snap-to-grid / endpoint alignment + temporary dimensions
        assert!(STUDIO_APP_HTML.contains("id=\"snap-enabled\""));
        assert!(STUDIO_APP_HTML.contains("id=\"snap-step\""));
        assert!(STUDIO_APP_JS.contains("computeSnapTransform"));
        assert!(STUDIO_APP_JS.contains("drawTemporaryDimensions"));

        // 3D click-to-place BCF clash pins
        assert!(STUDIO_APP_HTML.contains("id=\"btn-bcf-pin-mode\""));
        assert!(STUDIO_APP_HTML.contains("id=\"bcf-pin-modal\""));
        assert!(STUDIO_APP_JS.contains("/api/studio/bcf/pins"));
        assert!(STUDIO_APP_JS.contains("bcf_pin_created"));
        assert!(STUDIO_APP_JS.contains("bcf_pin_updated"));

        // Strict CSP & zero-CDN invariants preserved
        for forbidden_html in ["onclick=", "onchange=", "oninput=", "ondrop=", "<script>", "http://", "https://"] {
            assert!(!STUDIO_APP_HTML.contains(forbidden_html), "forbidden HTML construct: {forbidden_html}");
        }
        for forbidden_js in
            ["innerHTML", "outerHTML", "insertAdjacentHTML", "eval(", "new Function", "document.write", "http://", "https://"]
        {
            assert!(!STUDIO_APP_JS.contains(forbidden_js), "forbidden JS construct: {forbidden_js}");
        }
    }

    #[tokio::test]
    async fn phase5_families_metadata_schedules_csv_pdf_and_atomic_batch_undo() {
        let s = spawn_test_studio().await;
        let mut rx = s.state.studio_events.subscribe();

        let new_fam_body = serde_json::to_string(&serde_json::json!({
            "name": "Acoustic Partition 150mm",
            "category": "Wall",
            "default_dims_m": [4.0, 0.15, 3.2],
            "unit_cost_usd": 295.0,
            "fire_rating": "2HR",
            "parameters": { "STC": "54", "Core": "Double Layer GWB" }
        }))
        .unwrap();

        // Unauthenticated requests -> 401 (both read and mutating routes)
        for (method, path, body) in [
            (Method::GET, "/api/studio/families", None),
            (Method::GET, "/api/studio/schedules/qto", None),
            (Method::GET, "/api/studio/export/schedule-csv", None),
            (Method::GET, "/api/studio/export/schedule-pdf", None),
            (Method::POST, "/api/studio/families", Some(new_fam_body.as_str())),
            (Method::PATCH, "/api/studio/families/101", Some("{}")),
            (Method::PATCH, "/api/studio/elements/2001/meta", Some("{}")),
        ] {
            let (st, _, _) = http_call(s.addr, method.clone(), path, None, body).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {method} {path}");
        }

        // Viewer can read families, schedule, CSV, PDF
        let (st, _, fam_b) = http_call(s.addr, Method::GET, "/api/studio/families", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let fams: Vec<StudioFamilyTypeDto> = serde_json::from_slice(&fam_b).unwrap();
        assert!(fams.len() >= 10, "expected >=10 seeded Revit-parity family types");
        assert!(fams.iter().any(|f| f.family.id == 101 && f.instance_count >= 1));

        // Viewer cannot create/update family or update element metadata -> 403
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/families", Some(&s.viewer_tok), Some(&new_fam_body)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let viewer_patch_fam = serde_json::to_string(&serde_json::json!({ "unit_cost_usd": 199.0 })).unwrap();
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/families/101", Some(&s.viewer_tok), Some(&viewer_patch_fam)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let meta_body = serde_json::to_string(&serde_json::json!({
            "mark": "W-101A",
            "comments": "=CMD|' /C calc'!A0"
        }))
        .unwrap();
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2001/meta", Some(&s.viewer_tok), Some(&meta_body)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Negative validation -> 400 BAD_REQUEST (dims, cost, control chars, >16 params, create_element category mismatch)
        let mut too_many_params = serde_json::Map::new();
        for i in 0..17 {
            too_many_params.insert(format!("P{i}"), serde_json::Value::String("v".to_string()));
        }
        for bad_fam in [
            serde_json::json!({ "name": "BadDimLo", "category": "Wall", "default_dims_m": [0.001, 0.2, 3.0], "unit_cost_usd": 100.0 }),
            serde_json::json!({ "name": "BadDimHi", "category": "Wall", "default_dims_m": [600.0, 0.2, 3.0], "unit_cost_usd": 100.0 }),
            serde_json::json!({ "name": "BadCostNeg", "category": "Wall", "default_dims_m": [4.0, 0.2, 3.0], "unit_cost_usd": -1.0 }),
            serde_json::json!({ "name": "BadCostHi", "category": "Wall", "default_dims_m": [4.0, 0.2, 3.0], "unit_cost_usd": 2_000_000.0 }),
            serde_json::json!({ "name": "   ", "category": "Wall", "default_dims_m": [4.0, 0.2, 3.0], "unit_cost_usd": 100.0 }),
            serde_json::json!({ "name": "Bad\nCtrl", "category": "Wall", "default_dims_m": [4.0, 0.2, 3.0], "unit_cost_usd": 100.0 }),
            serde_json::json!({ "name": "TooManyParams", "category": "Wall", "default_dims_m": [4.0, 0.2, 3.0], "unit_cost_usd": 100.0, "parameters": too_many_params }),
        ] {
            let body = serde_json::to_string(&bad_fam).unwrap();
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/families", Some(&s.editor_tok), Some(&body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for bad family payload: {body}");
        }
        let bad_mark_body = serde_json::to_string(&serde_json::json!({ "mark": "BAD\x07MARK" })).unwrap();
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2001/meta", Some(&s.editor_tok), Some(&bad_mark_body)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let bad_create_mismatch = serde_json::to_string(&serde_json::json!({
            "category": "Beam",
            "x_m": 0.0, "y_m": 0.0, "z_m": 3.0,
            "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 0.4,
            "type_id": 101
        }))
        .unwrap();
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&bad_create_mismatch)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Outsider token -> 403
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/schedules/qto", Some(&s.outsider_tok), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Editor creates a new Wall family type -> 201 + WS family_updated
        let (st, _, created_b) = http_call(s.addr, Method::POST, "/api/studio/families", Some(&s.editor_tok), Some(&new_fam_body)).await;
        assert_eq!(st, StatusCode::CREATED, "create family failed: {}", String::from_utf8_lossy(&created_b));
        let created_fam: StudioFamilyTypeDto = serde_json::from_slice(&created_b).unwrap();
        assert_eq!(created_fam.family.category, "Wall");
        assert_eq!(created_fam.family.cost_unit, "m2");
        assert_eq!(created_fam.instance_count, 0);
        let ev1 = rx.try_recv().expect("expected family_updated WS event");
        assert_eq!(ev1.event_type, "family_updated");

        // Assigning a Wall family type to a Beam element -> 400 BAD_REQUEST
        let mismatch_body = serde_json::to_string(&serde_json::json!({ "type_id": created_fam.family.id })).unwrap();
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2010/meta", Some(&s.editor_tok), Some(&mismatch_body)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Editor updates Wall #2001 metadata with new family type + formula-injection comment -> 200 OK
        let assign_body = serde_json::to_string(&serde_json::json!({
            "type_id": created_fam.family.id,
            "mark": "W-ACOUSTIC-1",
            "level_name": "Level 1",
            "comments": "=SUM(1+1),\"quoted\"",
            "apply_type_dims": false
        }))
        .unwrap();
        let (st, _, meta_res_b) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2001/meta", Some(&s.editor_tok), Some(&assign_body)).await;
        assert_eq!(st, StatusCode::OK, "meta update failed: {}", String::from_utf8_lossy(&meta_res_b));
        let meta_res: StudioElementMetadata = serde_json::from_slice(&meta_res_b).unwrap();
        assert_eq!(meta_res.type_id, Some(created_fam.family.id));
        assert_eq!(meta_res.mark, "W-ACOUSTIC-1");

        // Also assign Wall #2002 to the same family type, then update family dims with apply_to_instances: true
        let assign2 = serde_json::to_string(&serde_json::json!({ "type_id": created_fam.family.id })).unwrap();
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2002/meta", Some(&s.editor_tok), Some(&assign2)).await;
        assert_eq!(st, StatusCode::OK);

        // Capture original #2001 and #2002 length_x before batch update
        let (_, _, sc_before_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_before: StudioSceneResponse = serde_json::from_slice(&sc_before_b).unwrap();
        let orig_2001_dx = {
            let e = sc_before.elements.iter().find(|e| e.id == 2001).unwrap();
            assert_eq!(e.mark, "W-ACOUSTIC-1");
            assert_eq!(e.type_id, Some(created_fam.family.id));
            e.bbox_max_m[0] - e.bbox_min_m[0]
        };
        let orig_2002_dx = {
            let e = sc_before.elements.iter().find(|e| e.id == 2002).unwrap();
            e.bbox_max_m[0] - e.bbox_min_m[0]
        };

        let patch_fam_body = serde_json::to_string(&serde_json::json!({
            "default_dims_m": [5.5, 0.20, 3.6],
            "unit_cost_usd": 310.0,
            "apply_to_instances": true
        }))
        .unwrap();
        let (st, _, upd_fam_b) = http_call(
            s.addr,
            Method::PATCH,
            &format!("/api/studio/families/{}", created_fam.family.id),
            Some(&s.editor_tok),
            Some(&patch_fam_body),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "patch family failed: {}", String::from_utf8_lossy(&upd_fam_b));
        let upd_fam: StudioFamilyTypeDto = serde_json::from_slice(&upd_fam_b).unwrap();
        assert_eq!(upd_fam.instance_count, 2);

        // Verify both instances resized to 5.5m, ONE atomic undo reverts BOTH, and ONE redo reapplies BOTH!
        let (_, _, sc_after_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_after: StudioSceneResponse = serde_json::from_slice(&sc_after_b).unwrap();
        let e2001 = sc_after.elements.iter().find(|e| e.id == 2001).unwrap();
        let e2002 = sc_after.elements.iter().find(|e| e.id == 2002).unwrap();
        assert!(((e2001.bbox_max_m[0] - e2001.bbox_min_m[0]) - 5.5).abs() < 1e-3);
        assert!(((e2002.bbox_max_m[0] - e2002.bbox_min_m[0]) - 5.5).abs() < 1e-3);

        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, sc_undone_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_undone: StudioSceneResponse = serde_json::from_slice(&sc_undone_b).unwrap();
        let u2001 = sc_undone.elements.iter().find(|e| e.id == 2001).unwrap();
        let u2002 = sc_undone.elements.iter().find(|e| e.id == 2002).unwrap();
        assert!(((u2001.bbox_max_m[0] - u2001.bbox_min_m[0]) - orig_2001_dx).abs() < 1e-3);
        assert!(((u2002.bbox_max_m[0] - u2002.bbox_min_m[0]) - orig_2002_dx).abs() < 1e-3);

        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, sc_redone_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_redone: StudioSceneResponse = serde_json::from_slice(&sc_redone_b).unwrap();
        let r2001 = sc_redone.elements.iter().find(|e| e.id == 2001).unwrap();
        let r2002 = sc_redone.elements.iter().find(|e| e.id == 2002).unwrap();
        assert!(((r2001.bbox_max_m[0] - r2001.bbox_min_m[0]) - 5.5).abs() < 1e-3);
        assert!(((r2002.bbox_max_m[0] - r2002.bbox_min_m[0]) - 5.5).abs() < 1e-3);

        // apply_type_dims: true with type_id omitted resolves current assigned family type and resizes
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let reset_dims_body = serde_json::to_string(&serde_json::json!({ "apply_type_dims": true })).unwrap();
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, "/api/studio/elements/2001/meta", Some(&s.editor_tok), Some(&reset_dims_body)).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, sc_reset_b) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_reset: StudioSceneResponse = serde_json::from_slice(&sc_reset_b).unwrap();
        let rs2001 = sc_reset.elements.iter().find(|e| e.id == 2001).unwrap();
        assert!(((rs2001.bbox_max_m[0] - rs2001.bbox_min_m[0]) - 5.5).abs() < 1e-3);

        // Stale element_meta pruning on Created-undo: recycled ID must not inherit old custom mark
        let create_wall = serde_json::to_string(&serde_json::json!({
            "category": "Wall",
            "x_m": 1.0, "y_m": 1.0, "z_m": 0.0,
            "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0,
            "type_id": created_fam.family.id
        }))
        .unwrap();
        let (st, _, tmp_el_b) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&create_wall)).await;
        assert_eq!(st, StatusCode::CREATED);
        let tmp_el: SceneElementDto = serde_json::from_slice(&tmp_el_b).unwrap();
        let stale_mark = serde_json::to_string(&serde_json::json!({ "mark": "STALE-MARK-99" })).unwrap();
        let (st, _, _) =
            http_call(s.addr, Method::PATCH, &format!("/api/studio/elements/{}/meta", tmp_el.id), Some(&s.editor_tok), Some(&stale_mark))
                .await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let create_plain = serde_json::to_string(&serde_json::json!({
            "category": "Wall",
            "x_m": 2.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0
        }))
        .unwrap();
        let (st, _, recycled_b) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&create_plain)).await;
        assert_eq!(st, StatusCode::CREATED);
        let recycled: SceneElementDto = serde_json::from_slice(&recycled_b).unwrap();
        assert_eq!(recycled.id, tmp_el.id);
        assert_ne!(recycled.mark, "STALE-MARK-99", "recycled element ID must not inherit undone element metadata");

        // Schedule QTO JSON
        let (st, _, sched_b) = http_call(s.addr, Method::GET, "/api/studio/schedules/qto", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let sched: StudioScheduleResponse = serde_json::from_slice(&sched_b).unwrap();
        assert_eq!(sched.total_elements, sched.rows.len());
        assert!(sched.grand_total_cost_usd > 0.0);
        assert!(sched.rows.iter().any(|r| r.element_id == 2001 && r.mark == "W-ACOUSTIC-1"));

        // RFC-4180 CSV export neutralizes formula injection (=SUM...) with leading single quote
        let (st, hdrs, csv_b) = http_call(s.addr, Method::GET, "/api/studio/export/schedule-csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(hdrs.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().contains("text/csv"));
        let csv_txt = String::from_utf8(csv_b).unwrap();
        assert!(csv_txt.starts_with("ElementId,Mark,Category,"));
        assert!(csv_txt.contains("\"'=SUM(1+1),\"\"quoted\"\"\""), "expected neutralized RFC-4180 CSV cell, got: {csv_txt}");

        // Pure-Rust PDF 1.4 export has valid header, xref, and %%EOF
        let (st, hdrs, pdf_b) = http_call(s.addr, Method::GET, "/api/studio/export/schedule-pdf", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(hdrs.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(), "application/pdf");
        assert!(pdf_b.starts_with(b"%PDF-1.4\n"));
        let pdf_s = String::from_utf8_lossy(&pdf_b);
        assert!(pdf_s.contains("REVCRAFT STUDIO - BIM SCHEDULE & 5D QTO SHEET"));
        assert!(pdf_s.contains("xref\n"));
        assert!(pdf_s.ends_with("%%EOF\n"));

        // Workset lease enforcement: Admin locks Architecture -> Editor cannot create/update Wall family or update Wall metadata (409)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "Architecture", unix_now_s(), 300).unwrap();
        let (st, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2001/meta", Some(&s.editor_tok), Some(&meta_body)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/families", Some(&s.editor_tok), Some(&new_fam_body)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, _) = http_call(
            s.addr,
            Method::PATCH,
            &format!("/api/studio/families/{}", created_fam.family.id),
            Some(&s.editor_tok),
            Some(&patch_fam_body),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
    }

    #[test]
    fn phase5_pdf_multipage_escaping_and_csv_formula_neutralization() {
        // CSV formula-injection prefix neutralization across all dangerous prefixes
        for prefix in ["=1+1", "+cmd", "-2+3", "@SUM(A1)", "\tTab", "\rCR"] {
            let escaped = escape_csv_text(prefix);
            assert!(
                escaped.starts_with('\'') || escaped.starts_with("\"'"),
                "expected leading single-quote neutralization for {prefix:?}, got {escaped:?}"
            );
        }

        // Multi-page PDF 1.4 (>= 30 rows => 2 pages) + special-char & non-ASCII escaping
        let rows: Vec<StudioScheduleRow> = (1..=30)
            .map(|i| StudioScheduleRow {
                element_id: 2000 + i,
                mark: format!("W({i})"),
                category: "Wall".to_string(),
                workset: "Architecture".to_string(),
                type_id: Some(101),
                type_name: "Wall \\ (Special) café".to_string(),
                level_name: "Level 1".to_string(),
                length_m: 4.0,
                width_m: 0.2,
                height_m: 3.0,
                area_m2: 12.0,
                volume_m3: 2.4,
                quantity: 12.0,
                unit: "m2".to_string(),
                unit_cost_usd: 200.0,
                total_cost_usd: 2400.0,
                comments: "OK (a\\b)".to_string(),
            })
            .collect();
        let resp = StudioScheduleResponse {
            project_name: "MultiPage (Test)".to_string(),
            total_elements: rows.len(),
            total_area_m2: 360.0,
            total_volume_m3: 72.0,
            grand_total_cost_usd: 72_000.0,
            rows,
            category_subtotals: vec![],
        };
        let pdf = export_schedule_pdf(&resp);
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        let s = String::from_utf8_lossy(&pdf);
        assert!(s.contains("/Count 2 >>"), "expected 2-page PDF, got header");
        assert!(s.contains("\\(") && s.contains("\\)") && s.contains("\\\\"), "expected escaped PDF parens and backslash");
        assert!(s.contains("caf?"), "expected non-ASCII replacement with ?");
        assert!(s.contains("xref\n") && s.ends_with("%%EOF\n"));
    }

    #[test]
    fn phase5_ui_2d_drafting_schedules_and_families_static_contract() {
        // Interactive 2D drafting HUD controls
        assert!(STUDIO_APP_HTML.contains("id=\"btn-draft-2d\""));
        assert!(STUDIO_APP_HTML.contains("id=\"draft-category\""));
        assert!(STUDIO_APP_JS.contains("commitDraft2dStroke"));
        assert!(STUDIO_APP_JS.contains("orthoScreenToWorld"));

        // Live editable BIM Schedules / 5D QTO tab & CSV/PDF export
        assert!(STUDIO_APP_HTML.contains("data-tab=\"schedules\""));
        assert!(STUDIO_APP_HTML.contains("id=\"tab-schedules\""));
        assert!(STUDIO_APP_JS.contains("/api/studio/schedules/qto"));
        assert!(STUDIO_APP_JS.contains("schedule-csv"));
        assert!(STUDIO_APP_JS.contains("schedule-pdf"));

        // Interactive Family Type & Parameter Editor tab
        assert!(STUDIO_APP_HTML.contains("data-tab=\"families\""));
        assert!(STUDIO_APP_HTML.contains("id=\"tab-families\""));
        assert!(STUDIO_APP_JS.contains("/api/studio/families"));
        assert!(STUDIO_APP_JS.contains("family_updated"));
    }

    #[test]
    fn phase6_obb_sat_geometry_hard_clearance_rotated_and_separated() {
        // 1. Hard axis-aligned overlap
        let a = OrientedBox3D::from_aabb_m([0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0);
        let b = OrientedBox3D::from_aabb_m([1.5, 0.5, 0.5], [3.5, 1.5, 1.5], 0.0);
        let (pen, is_hard) = obb_sat_test(&a, &b, 0.0).expect("expected hard clash");
        assert!(is_hard);
        assert!((pen - 0.5).abs() < 1e-6);

        // 2. Coplanar face touch (wall resting on slab) must NOT be a hard clash
        let slab = OrientedBox3D::from_aabb_m([0.0, 0.0, -0.25], [10.0, 10.0, 0.0], 0.0);
        let wall = OrientedBox3D::from_aabb_m([0.0, 0.0, 0.0], [10.0, 0.25, 3.0], 0.0);
        assert!(obb_sat_test(&slab, &wall, 0.0).is_none());

        // 3. Clearance clash when separated by 0.05m and tolerance_m = 0.10m
        let c = OrientedBox3D::from_aabb_m([2.05, 0.0, 0.0], [3.0, 2.0, 2.0], 0.0);
        assert!(obb_sat_test(&a, &c, 0.0).is_none());
        let (gap, is_hard_c) = obb_sat_test(&a, &c, 0.10).expect("expected clearance clash");
        assert!(!is_hard_c);
        assert!((gap - 0.05).abs() < 1e-6);
        assert!(obb_sat_test(&a, &c, 0.02).is_none());

        // 4. Rotated 45-deg OBBs separated diagonally along rotated axis
        let r1 = OrientedBox3D::from_aabb_m([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], std::f64::consts::FRAC_PI_4);
        let r2 = OrientedBox3D::from_aabb_m([1.15, 1.15, 0.0], [2.15, 2.15, 1.0], std::f64::consts::FRAC_PI_4);
        assert!(obb_sat_test(&r1, &r2, 0.0).is_none(), "SAT should separate diagonal 45-deg OBBs");

        // 5. Rotated 45-deg OBBs that DO intersect
        let r3 = OrientedBox3D::from_aabb_m([0.35, 0.35, 0.0], [1.35, 1.35, 1.0], std::f64::consts::FRAC_PI_4);
        let (r_pen, r_hard) = obb_sat_test(&r1, &r3, 0.0).expect("expected rotated OBB intersection");
        assert!(r_hard);
        assert!(r_pen > 0.1);

        // 6. True Euclidean diagonal clearance: (0.08, 0.08) => sqrt(0.0128) ~= 0.113137m
        //    Must NOT false-positive at tolerance 0.10m (L-inf would), MUST fire at 0.12m.
        let d1 = OrientedBox3D::from_aabb_m([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
        let d2 = OrientedBox3D::from_aabb_m([1.08, 1.08, 0.0], [2.08, 2.08, 1.0], 0.0);
        assert!(obb_sat_test(&d1, &d2, 0.10).is_none(), "diagonal gap 0.1131m must not trigger 0.10m clearance");
        let (diag_gap, diag_hard) = obb_sat_test(&d1, &d2, 0.12).expect("diagonal gap 0.1131m must trigger 0.12m clearance");
        assert!(!diag_hard);
        assert!((diag_gap - (0.08_f64.hypot(0.08))).abs() < 1e-5);

        // 7. Non-finite coordinates / tolerance fail closed
        let nan_box = OrientedBox3D::from_aabb_m([f64::NAN, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
        assert!(obb_sat_test(&nan_box, &a, 0.0).is_none());
        assert!(obb_sat_test(&a, &b, f64::NAN).is_none());
        assert!(obb_sat_test(&a, &b, f64::INFINITY).is_none());
    }

    #[tokio::test]
    async fn phase6_clash_detection_dedup_bcf_sync_and_csv_pdf_exports() {
        let s = spawn_test_studio().await;

        // Place a new intersecting Structural Beam and MEP Pipe at (2..6, 2..2.3, 2.0..2.4)
        let beam_body = serde_json::json!({
            "category": "Beam",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 2.0,
            "length_x_m": 4.0,
            "width_y_m": 0.3,
            "height_z_m": 0.4
        })
        .to_string();
        let (st, _, b_raw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&beam_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let beam_el: SceneElementDto = serde_json::from_slice(&b_raw).unwrap();

        let pipe_body = serde_json::json!({
            "category": "Pipe",
            "x_m": 3.5,
            "y_m": 1.0,
            "z_m": 2.1,
            "length_x_m": 0.2,
            "width_y_m": 2.5,
            "height_z_m": 0.2
        })
        .to_string();
        let (st, _, p_raw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&pipe_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let pipe_el: SceneElementDto = serde_json::from_slice(&p_raw).unwrap();

        // Place a near-miss Pipe separated by 0.05m above the Beam for Clearance E2E
        let near_pipe_body = serde_json::json!({
            "category": "Pipe",
            "x_m": 4.5,
            "y_m": 2.05,
            "z_m": 2.45,
            "length_x_m": 0.2,
            "width_y_m": 0.2,
            "height_z_m": 0.2
        })
        .to_string();
        let (st, _, np_raw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&near_pipe_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let near_pipe_el: SceneElementDto = serde_json::from_slice(&np_raw).unwrap();

        // 1. Run clash scan filtered to Structure vs MEP (hard only at tolerance 0.0)
        let (st, _, clash_raw) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/clashes?tolerance_m=0.0&discipline_a=Structure&discipline_b=MEP",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let report: StudioClashReport = serde_json::from_slice(&clash_raw).unwrap();
        let expected_key = canonical_clash_key(beam_el.id, pipe_el.id);
        let found = report.clashes.iter().find(|c| c.clash_key == expected_key).expect("expected Beam-Pipe hard clash");
        assert_eq!(found.severity, "Hard");
        assert_eq!(found.geometry_mode, "AABB/SAT");
        assert!(found.penetration_m > 0.15);
        assert!(found.overlap_volume_m3 > 0.005);
        assert!(found.centroid_m[0] >= 3.5 && found.centroid_m[0] <= 3.7);
        assert!(found.existing_bcf_issue_id.is_none());

        // 1b. HTTP Clearance clash E2E with tolerance_m=0.10
        let (st, _, clear_raw) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/clashes?tolerance_m=0.10&discipline_a=Structure&discipline_b=MEP",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let clear_report: StudioClashReport = serde_json::from_slice(&clear_raw).unwrap();
        let near_key = canonical_clash_key(beam_el.id, near_pipe_el.id);
        let near_found = clear_report.clashes.iter().find(|c| c.clash_key == near_key).expect("expected Beam-Pipe clearance clash");
        assert_eq!(near_found.severity, "Clearance");
        assert!((near_found.penetration_m - 0.05).abs() < 1e-4);

        // 1c. include_hosted_openings=false skips Wall-Door pair, true includes it
        let h_wall_body = serde_json::json!({
            "category": "Wall",
            "x_m": 20.0,
            "y_m": 20.0,
            "z_m": 0.0,
            "length_x_m": 4.0,
            "width_y_m": 0.25,
            "height_z_m": 3.0
        })
        .to_string();
        let (st, _, hw_raw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&h_wall_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let hw_el: SceneElementDto = serde_json::from_slice(&hw_raw).unwrap();

        let h_door_body = serde_json::json!({
            "category": "Door",
            "x_m": 21.0,
            "y_m": 19.95,
            "z_m": 0.0,
            "length_x_m": 0.9,
            "width_y_m": 0.35,
            "height_z_m": 2.1
        })
        .to_string();
        let (st, _, hd_raw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&h_door_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let hd_el: SceneElementDto = serde_json::from_slice(&hd_raw).unwrap();
        let hosted_key = canonical_clash_key(hw_el.id, hd_el.id);

        let (st, _, no_hosted_raw) =
            http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=0.0&include_hosted_openings=false", Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st, StatusCode::OK);
        let no_hosted: StudioClashReport = serde_json::from_slice(&no_hosted_raw).unwrap();
        assert!(!no_hosted.clashes.iter().any(|c| c.clash_key == hosted_key), "hosted Wall-Door pair must be skipped by default");

        let (st, _, with_hosted_raw) =
            http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=0.0&include_hosted_openings=true", Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st, StatusCode::OK);
        let with_hosted: StudioClashReport = serde_json::from_slice(&with_hosted_raw).unwrap();
        assert!(
            with_hosted.clashes.iter().any(|c| c.clash_key == hosted_key),
            "hosted Wall-Door pair must appear when include_hosted_openings=true"
        );

        // 2. Sync clashes to BCF (first pass creates deduplicated BCF pin + emits clashes_synced WS event)
        let mut ws_rx = s.state.studio_events.subscribe();
        let sync_body = serde_json::json!({
            "tolerance_m": 0.0,
            "discipline_a": "Structure",
            "discipline_b": "MEP"
        })
        .to_string();
        let (st, _, sync1_raw) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(&sync_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let sync1: SyncClashesBcfResponse = serde_json::from_slice(&sync1_raw).unwrap();
        assert!(sync1.created_count >= 1);
        let linked_issue_id = sync1
            .report
            .clashes
            .iter()
            .find(|c| c.clash_key == expected_key)
            .and_then(|c| c.existing_bcf_issue_id.clone())
            .expect("expected linked BCF issue id");

        let ws_ev = ws_rx.try_recv().expect("expected clashes_synced WS event on sync create");
        assert_eq!(ws_ev.event_type, "clashes_synced");

        // 3. Second sync must be 100% idempotent (0 new BCF issues created, no WS event emitted)
        let (st, _, sync2_raw) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(&sync_body)).await;
        assert_eq!(st, StatusCode::OK);
        let sync2: SyncClashesBcfResponse = serde_json::from_slice(&sync2_raw).unwrap();
        assert_eq!(sync2.created_count, 0);
        assert!(sync2.skipped_existing_count >= 1);
        assert!(ws_rx.try_recv().is_err(), "no clashes_synced WS event should emit when created_count == 0");

        // 3b. Closing the BCF issue allows sync-bcf to re-create a fresh BCF pin if clash still exists
        let close_body = serde_json::json!({ "status": "closed", "note": "Closed before re-check" }).to_string();
        let (st, _, _) = http_call(
            s.addr,
            Method::POST,
            &format!("/api/studio/bcf/pins/{linked_issue_id}/transition"),
            Some(&s.reviewer_tok),
            Some(&close_body),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        // Drain bcf_pin_updated WS event
        let _ = ws_rx.try_recv();

        let (st, _, sync3_raw) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(&sync_body)).await;
        assert_eq!(st, StatusCode::CREATED);
        let sync3: SyncClashesBcfResponse = serde_json::from_slice(&sync3_raw).unwrap();
        assert!(sync3.created_count >= 1);
        let new_issue_id = sync3
            .report
            .clashes
            .iter()
            .find(|c| c.clash_key == expected_key)
            .and_then(|c| c.existing_bcf_issue_id.clone())
            .expect("expected re-created BCF issue id after Closed");
        assert_ne!(new_issue_id, linked_issue_id);

        // 4. CSV Clash Export
        let (st, hdrs, csv_raw) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/export/clash-csv?discipline_a=Structure&discipline_b=MEP",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(hdrs.get(header::X_CONTENT_TYPE_OPTIONS).and_then(|v| v.to_str().ok()), Some("nosniff"));
        let csv_str = String::from_utf8(csv_raw).unwrap();
        assert!(csv_str.starts_with("ClashKey,Severity,GeometryMode,"));
        assert!(csv_str.contains(&expected_key));
        assert!(csv_str.contains("\r\n"));

        // 5. Pure-Rust PDF 1.4 Clash Export
        let (st, hdrs, pdf_raw) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/export/clash-pdf?discipline_a=Structure&discipline_b=MEP",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("application/pdf"));
        assert_eq!(hdrs.get(header::X_CONTENT_TYPE_OPTIONS).and_then(|v| v.to_str().ok()), Some("nosniff"));
        assert!(pdf_raw.starts_with(b"%PDF-1.4\n"));
        let pdf_s = String::from_utf8_lossy(&pdf_raw);
        assert!(pdf_s.contains("AUTOMATED 3D CLASH DETECTION REPORT"));
        assert!(pdf_s.contains("xref\n") && pdf_s.ends_with("%%EOF\n"));

        // 6. Collaboration snapshot includes current_user for client-side conflict banner
        let (st, _, collab_raw) = http_call(s.addr, Method::GET, "/api/studio/collaboration", Some(&s.editor_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let collab: StudioCollaborationSnapshot = serde_json::from_slice(&collab_raw).unwrap();
        assert_eq!(collab.current_user.as_deref(), Some("studio-editor"));
    }

    #[tokio::test]
    async fn phase6_clash_rbac_401_403_and_input_validation_400() {
        let s = spawn_test_studio().await;

        // Unauthenticated -> 401 on all 4 Phase 6 routes
        for (m, path, body) in [
            (Method::GET, "/api/studio/clashes", None),
            (Method::POST, "/api/studio/clashes/sync-bcf", Some("{}")),
            (Method::GET, "/api/studio/export/clash-csv", None),
            (Method::GET, "/api/studio/export/clash-pdf", None),
        ] {
            let (st, _, _) = http_call(s.addr, m, path, None, body).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // Viewer -> 403 on POST /api/studio/clashes/sync-bcf (Reviewer+ required)
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.viewer_tok), Some("{}")).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Invalid tolerance_m -> 400
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=-0.2", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=2.5", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Invalid discipline -> 400
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/clashes?discipline_a=PlumbingMagic", Some(&s.viewer_tok), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Invalid max_create (0 and >100) -> 400; valid max_create=1 succeeds
        let (st, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(r#"{"max_create":0}"#)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(r#"{"max_create":101}"#)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _, cap_raw) =
            http_call(s.addr, Method::POST, "/api/studio/clashes/sync-bcf", Some(&s.reviewer_tok), Some(r#"{"max_create":1}"#)).await;
        assert!(st == StatusCode::OK || st == StatusCode::CREATED);
        let cap_resp: SyncClashesBcfResponse = serde_json::from_slice(&cap_raw).unwrap();
        assert!(cap_resp.created_count <= 1);

        // CSV formula-injection neutralization check
        let inj_report = StudioClashReport {
            project_name: "=CMD()".to_string(),
            tolerance_m: 0.0,
            total_clashes: 1,
            hard_clashes: 1,
            clearance_clashes: 0,
            rotated_obb_clashes: 0,
            linked_bcf_count: 0,
            truncated: false,
            clashes: vec![StudioClashItem {
                clash_key: "el-1:el-2".to_string(),
                element_a_id: 1,
                element_a_mark: "=SUM(A1)".to_string(),
                element_a_category: "+Beam".to_string(),
                element_a_workset: "-Structure".to_string(),
                element_b_id: 2,
                element_b_mark: "@Pipe".to_string(),
                element_b_category: "Pipe".to_string(),
                element_b_workset: "MEP".to_string(),
                severity: "Hard".to_string(),
                geometry_mode: "AABB/SAT".to_string(),
                penetration_m: 0.1,
                overlap_volume_m3: 0.01,
                centroid_m: [1.0, 2.0, 3.0],
                existing_bcf_issue_id: None,
            }],
        };
        let inj_csv = export_clash_csv(&inj_report);
        assert!(inj_csv.contains("'=SUM(A1)"), "leading '=' must be neutralized in clash CSV");
        assert!(inj_csv.contains("'+Beam"), "leading '+' must be neutralized in clash CSV");
        assert!(inj_csv.contains("'-Structure"), "leading '-' must be neutralized in clash CSV");
        assert!(inj_csv.contains("'@Pipe"), "leading '@' must be neutralized in clash CSV");

        // Multi-page PDF unit check (30 clashes => 2 pages)
        let clashes: Vec<StudioClashItem> = (1..=30)
            .map(|i| StudioClashItem {
                clash_key: format!("el-100:el-{}", 200 + i),
                element_a_id: 100,
                element_a_mark: "B-100".to_string(),
                element_a_category: "Beam".to_string(),
                element_a_workset: "Structure".to_string(),
                element_b_id: 200 + i,
                element_b_mark: format!("P-{i}"),
                element_b_category: "Pipe".to_string(),
                element_b_workset: "MEP".to_string(),
                severity: "Hard".to_string(),
                geometry_mode: "AABB/SAT".to_string(),
                penetration_m: 0.125,
                overlap_volume_m3: 0.0085,
                centroid_m: [3.0, 2.0, 2.5],
                existing_bcf_issue_id: None,
            })
            .collect();
        let multi = StudioClashReport {
            project_name: "MultiClash (Test)".to_string(),
            tolerance_m: 0.0,
            total_clashes: clashes.len(),
            hard_clashes: clashes.len(),
            clearance_clashes: 0,
            rotated_obb_clashes: 0,
            linked_bcf_count: 0,
            truncated: false,
            clashes,
        };
        let pdf = export_clash_pdf(&multi);
        let pdf_s = String::from_utf8_lossy(&pdf);
        assert!(pdf_s.contains("/Count 2 >>"), "expected 2-page clash PDF");
        assert!(pdf_s.contains("xref\n") && pdf_s.ends_with("%%EOF\n"));
    }

    #[test]
    fn phase6_ui_clashes_presence_bar_and_conflict_banner_static_contract() {
        assert!(STUDIO_APP_HTML.contains("id=\"collab-presence-bar\""));
        assert!(STUDIO_APP_HTML.contains("role=\"group\""));
        assert!(STUDIO_APP_HTML.contains("id=\"workset-conflict-banner\""));
        assert!(STUDIO_APP_HTML.contains("data-tab=\"clashes\""));
        assert!(STUDIO_APP_HTML.contains("id=\"tab-clashes\""));
        assert!(STUDIO_APP_JS.contains("renderCollabPresenceBar"));
        assert!(STUDIO_APP_JS.contains("renderWorksetConflictBanner"));
        assert!(STUDIO_APP_JS.contains("clashScanSeq"));
        assert!(STUDIO_APP_JS.contains("reconcileHighlightedClash"));
        assert!(STUDIO_APP_JS.contains("safeHexColor"));
        assert!(STUDIO_APP_JS.contains("/api/studio/clashes"));
        assert!(STUDIO_APP_JS.contains("/api/studio/clashes/sync-bcf"));
        assert!(STUDIO_APP_JS.contains("clash-csv"));
        assert!(STUDIO_APP_JS.contains("clash-pdf"));
        assert!(STUDIO_APP_JS.contains("clashes_synced"));
    }

    #[tokio::test]
    async fn phase7_rotated_yaw_authoring_undo_redo_and_obb_sat_http_clash_sweep() {
        let s = spawn_test_studio().await;

        // Invalid yaw_deg (positive and negative out of bounds) -> 400
        for bad_yaw in [400.0, -400.0] {
            let body = format!(
                r#"{{"category":"Beam","x_m":100.0,"y_m":100.0,"z_m":2.0,"length_x_m":2.0,"width_y_m":0.3,"height_z_m":0.4,"yaw_deg":{bad_yaw}}}"#
            );
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(&body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for yaw_deg={bad_yaw}");
        }

        // Boundary yaw_deg (±360.0) normalizes to 0.0
        let (st_bnd, _, bnd_raw) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/elements",
            Some(&s.editor_tok),
            Some(r#"{"category":"Beam","x_m":150.0,"y_m":150.0,"z_m":2.0,"length_x_m":1.0,"width_y_m":0.2,"height_z_m":0.3,"yaw_deg":-360.0}"#),
        )
        .await;
        assert_eq!(st_bnd, StatusCode::CREATED);
        let bnd_el: SceneElementDto = serde_json::from_slice(&bnd_raw).unwrap();
        assert!(bnd_el.yaw_rad.abs() < 1e-6);

        // PATCH with invalid yaw_deg -> 400
        let (st_bad_patch, _, _) = http_call(
            s.addr,
            Method::PATCH,
            &format!("/api/studio/elements/{}", bnd_el.id),
            Some(&s.editor_tok),
            Some(r#"{"yaw_deg":540.0}"#),
        )
        .await;
        assert_eq!(st_bad_patch, StatusCode::BAD_REQUEST);

        // Place two 45-degree rotated slender beams near each other in an isolated region (x~100, y~100):
        // Each is 2.0m x 0.2m x 0.4m rotated 45 deg.
        // Element A center (100.0, 100.0, 2.0), Element B center (100.7, 99.3, 2.0).
        // Their world AABBs overlap strongly (rotated half-extents ~0.778m each => overlap > 0.8m on X and Y),
        // yet along the rotated perpendicular axis (45 deg normal), center separation is ~0.99m > 0.2m width -> NO clash under true OBB/SAT!
        let (st_a, _, body_a) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/elements",
            Some(&s.editor_tok),
            Some(
                r#"{"category":"Beam","x_m":100.0,"y_m":100.0,"z_m":2.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":0.4,"yaw_deg":45.0}"#,
            ),
        )
        .await;
        assert_eq!(st_a, StatusCode::CREATED);
        let el_a: SceneElementDto = serde_json::from_slice(&body_a).unwrap();
        assert!((el_a.yaw_rad - std::f64::consts::FRAC_PI_4).abs() < 1e-6);

        let (st_b, _, body_b) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/elements",
            Some(&s.editor_tok),
            Some(
                r#"{"category":"Pipe","x_m":100.7,"y_m":99.3,"z_m":2.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":0.4,"yaw_deg":45.0}"#,
            ),
        )
        .await;
        assert_eq!(st_b, StatusCode::CREATED);
        let el_b: SceneElementDto = serde_json::from_slice(&body_b).unwrap();
        assert!((el_b.yaw_rad - std::f64::consts::FRAC_PI_4).abs() < 1e-6);

        // Verify GET /api/studio/clashes does NOT falsely flag the separated 45-deg pair
        let (st_c0, _, c0_raw) = http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=0.0", Some(&s.viewer_tok), None).await;
        assert_eq!(st_c0, StatusCode::OK);
        let rep0: StudioClashReport = serde_json::from_slice(&c0_raw).unwrap();
        let pair_key = format!("el-{}:el-{}", el_a.id.min(el_b.id), el_a.id.max(el_b.id));
        assert!(
            !rep0.clashes.iter().any(|c| c.clash_key == pair_key),
            "Separated 45-deg OBB pair must not be falsely flagged by SAT even though world AABBs overlap"
        );

        // Now PATCH el_b to -45 deg (crossing el_a) and move closer so they genuinely intersect as rotated OBBs
        let (st_p, _, p_raw) = http_call(
            s.addr,
            Method::PATCH,
            &format!("/api/studio/elements/{}", el_b.id),
            Some(&s.editor_tok),
            Some(r#"{"x_m":100.1,"y_m":99.9,"yaw_deg":-45.0}"#),
        )
        .await;
        assert_eq!(st_p, StatusCode::OK);
        let el_b_patched: SceneElementDto = serde_json::from_slice(&p_raw).unwrap();
        assert!((el_b_patched.yaw_rad + std::f64::consts::FRAC_PI_4).abs() < 1e-6);

        // Verify HTTP clash sweep reports true OBB/SAT clash with rotated_obb_clashes >= 1
        let (st_c1, _, c1_raw) = http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=0.0", Some(&s.viewer_tok), None).await;
        assert_eq!(st_c1, StatusCode::OK);
        let rep1: StudioClashReport = serde_json::from_slice(&c1_raw).unwrap();
        let hit = rep1.clashes.iter().find(|c| c.clash_key == pair_key).expect("intersecting rotated OBBs must clash");
        assert_eq!(hit.geometry_mode, "OBB/SAT");
        assert_eq!(hit.severity, "Hard");
        assert!(rep1.rotated_obb_clashes >= 1);
        // True Sutherland-Hodgman OBB overlap volume for two perpendicular 0.2m-wide x 0.4m-tall bars is ~0.016 m3
        // (far smaller than the conservative world-AABB overlap!)
        assert!(
            hit.overlap_volume_m3 > 0.005 && hit.overlap_volume_m3 < 0.05,
            "rotated OBB overlap_volume_m3 should reflect true clipped polygon area, got {}",
            hit.overlap_volume_m3
        );

        // Undo PATCH -> restores el_b yaw back to +45 deg and separated position
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        let (st_sc, _, sc_raw) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let scene: StudioSceneResponse = serde_json::from_slice(&sc_raw).unwrap();
        let restored = scene.elements.iter().find(|e| e.id == el_b.id).unwrap();
        assert!((restored.yaw_rad - std::f64::consts::FRAC_PI_4).abs() < 1e-6, "Undo must restore yaw_rad");

        // Redo PATCH -> reapplies -45 deg yaw
        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        let (st_sc2, _, sc2_raw) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc2, StatusCode::OK);
        let scene2: StudioSceneResponse = serde_json::from_slice(&sc2_raw).unwrap();
        let redone = scene2.elements.iter().find(|e| e.id == el_b.id).unwrap();
        assert!((redone.yaw_rad + std::f64::consts::FRAC_PI_4).abs() < 1e-6, "Redo must reapply yaw_rad");

        // Delete rotated el_b -> Undo Delete must restore yaw_rad & metadata
        let (st_del, _, _) =
            http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{}", el_b.id), Some(&s.editor_tok), None).await;
        assert_eq!(st_del, StatusCode::OK);
        let (st_ud, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st_ud, StatusCode::OK);
        let (_, _, sc_ud_raw) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_ud: StudioSceneResponse = serde_json::from_slice(&sc_ud_raw).unwrap();
        let undel = sc_ud.elements.iter().find(|e| e.id == el_b.id).expect("Undo Delete must restore element");
        assert!((undel.yaw_rad + std::f64::consts::FRAC_PI_4).abs() < 1e-6, "Undo Delete must preserve yaw_rad");

        // StudioCommand::Created Undo + Redo preserves yaw_rad
        let (st_cr, _, cr_raw) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/elements",
            Some(&s.editor_tok),
            Some(
                r#"{"category":"Beam","x_m":180.0,"y_m":180.0,"z_m":2.0,"length_x_m":1.5,"width_y_m":0.2,"height_z_m":0.3,"yaw_deg":60.0}"#,
            ),
        )
        .await;
        assert_eq!(st_cr, StatusCode::CREATED);
        let cr_el: SceneElementDto = serde_json::from_slice(&cr_raw).unwrap();
        let (st_uc, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.editor_tok), None).await;
        assert_eq!(st_uc, StatusCode::OK);
        let (st_rc, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.editor_tok), None).await;
        assert_eq!(st_rc, StatusCode::OK);
        let (_, _, sc_rc_raw) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_rc: StudioSceneResponse = serde_json::from_slice(&sc_rc_raw).unwrap();
        let rc_el = sc_rc.elements.iter().find(|e| e.id == cr_el.id).expect("Redo Created must restore element");
        assert!((rc_el.yaw_rad - 60.0_f64.to_radians()).abs() < 1e-6, "Redo Created must preserve yaw_rad");

        // Native RvtWriter::placed_family_geometries Transform3D yaw ingestion test + live HTTP clash sweep
        let (native_a_id, native_b_id) = {
            let mut w = s.state.writer.write().unwrap();
            let mut cat = s.state.catalog.write().unwrap();
            let native_a = 99_101u32;
            let native_b = 99_102u32;
            w.add_element(ElementSpec {
                id: native_a,
                category: CategoryId::StructuralColumn,
                placed: true,
                bbox: FeetBox { min: [m_to_ft(200.0), m_to_ft(200.0), 0.0], max: [m_to_ft(202.0), m_to_ft(200.2), m_to_ft(3.0)] },
                refs: vec![1001],
            });
            w.add_element(ElementSpec {
                id: native_b,
                category: CategoryId::Pipe,
                placed: true,
                bbox: FeetBox { min: [m_to_ft(200.0), m_to_ft(200.0), 0.0], max: [m_to_ft(202.0), m_to_ft(200.2), m_to_ft(3.0)] },
                refs: vec![1001],
            });
            let theta = 30.0_f64.to_radians();
            let (sin_t, cos_t) = theta.sin_cos();
            let xform = revcraft_rvt_writer::Transform3D {
                origin_m: [201.0, 200.1, 1.5],
                axes: [[cos_t, sin_t, 0.0], [-sin_t, cos_t, 0.0], [0.0, 0.0, 1.0]],
            };
            w.add_placed_family_geometry(revcraft_rvt_writer::PlacedFamilyGeometrySpec {
                id: native_a,
                symbol_id: 1,
                level_id: 1001,
                transform: xform,
                partition_id: None,
            });
            // Ensure no catalog yaw_rad override exists for native_a
            cat.element_meta.remove(&native_a);
            let resolved = resolve_element_yaw_rad(&w, &cat, native_a);
            assert!((resolved - theta).abs() < 1e-6, "Must ingest native Transform3D yaw from placed_family_geometries");
            (native_a, native_b)
        };
        let (st_nc, _, nc_raw) = http_call(s.addr, Method::GET, "/api/studio/clashes?tolerance_m=0.0", Some(&s.viewer_tok), None).await;
        assert_eq!(st_nc, StatusCode::OK);
        let nc_rep: StudioClashReport = serde_json::from_slice(&nc_raw).unwrap();
        let native_key = format!("el-{native_a_id}:el-{native_b_id}");
        let native_hit = nc_rep.clashes.iter().find(|c| c.clash_key == native_key).expect("native rotated pair must clash via HTTP");
        assert_eq!(native_hit.geometry_mode, "OBB/SAT");
    }

    #[tokio::test]
    async fn phase7_scene_chunks_lod_streaming_camera_sort_and_validation() {
        let s = spawn_test_studio().await;

        // Unauthenticated -> 401
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene/chunks", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Validation: limit=0, limit=2001, bad lod, partial camera coords, out-of-bounds camera coord -> 400
        for bad_url in [
            "/api/studio/scene/chunks?limit=0",
            "/api/studio/scene/chunks?limit=2001",
            "/api/studio/scene/chunks?lod=ultra",
            "/api/studio/scene/chunks?cam_x_m=1.0",
            "/api/studio/scene/chunks?cam_x_m=1.0&cam_y_m=2.0",
            "/api/studio/scene/chunks?cam_x_m=99999.0&cam_y_m=0.0&cam_z_m=0.0",
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::GET, bad_url, Some(&s.viewer_tok), None).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad_url}");
        }

        // Valid paginated chunk request sorted by camera proximity
        let (st1, _, raw1) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/scene/chunks?offset=0&limit=3&lod=high&cam_x_m=0.0&cam_y_m=0.0&cam_z_m=0.0",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st1, StatusCode::OK);
        let chunk1: StudioSceneChunkResponse = serde_json::from_slice(&raw1).unwrap();
        assert_eq!(chunk1.offset, 0);
        assert_eq!(chunk1.limit, 3);
        assert_eq!(chunk1.elements.len(), 3);
        assert!(chunk1.total_elements >= 3);
        assert_eq!(chunk1.lod_tier, "high");
        assert_eq!(chunk1.point_cloud_stride, 1);
        assert_eq!(chunk1.lod_summary.total_elements, chunk1.total_elements);
        assert_eq!(chunk1.has_more, chunk1.total_elements > 3);
        if chunk1.has_more {
            assert_eq!(chunk1.next_offset, Some(3));
        }

        // Verify monotonic non-decreasing squared distance from camera (0, 0, 0)
        let dist2 = |e: &SceneElementDto| {
            let cx = 0.5 * (e.bbox_min_m[0] + e.bbox_max_m[0]);
            let cy = 0.5 * (e.bbox_min_m[1] + e.bbox_max_m[1]);
            let cz = 0.5 * (e.bbox_min_m[2] + e.bbox_max_m[2]);
            cx * cx + cy * cy + cz * cz
        };
        assert!(dist2(&chunk1.elements[0]) <= dist2(&chunk1.elements[1]) + 1e-6);
        assert!(dist2(&chunk1.elements[1]) <= dist2(&chunk1.elements[2]) + 1e-6);

        // Low LOD -> point_cloud_stride == 4
        let (st2, _, raw2) =
            http_call(s.addr, Method::GET, "/api/studio/scene/chunks?offset=3&limit=3&lod=low", Some(&s.viewer_tok), None).await;
        assert_eq!(st2, StatusCode::OK);
        let chunk2: StudioSceneChunkResponse = serde_json::from_slice(&raw2).unwrap();
        assert_eq!(chunk2.lod_tier, "low");
        assert_eq!(chunk2.point_cloud_stride, 4);

        // Medium LOD -> point_cloud_stride == 2, Auto LOD -> recommended tier
        let (st_med, _, med_raw) =
            http_call(s.addr, Method::GET, "/api/studio/scene/chunks?offset=0&limit=5&lod=medium", Some(&s.viewer_tok), None).await;
        assert_eq!(st_med, StatusCode::OK);
        let chunk_med: StudioSceneChunkResponse = serde_json::from_slice(&med_raw).unwrap();
        assert_eq!(chunk_med.lod_tier, "medium");
        assert_eq!(chunk_med.point_cloud_stride, 2);

        let (st_auto, _, auto_raw) =
            http_call(s.addr, Method::GET, "/api/studio/scene/chunks?offset=0&limit=5&lod=auto", Some(&s.viewer_tok), None).await;
        assert_eq!(st_auto, StatusCode::OK);
        let chunk_auto: StudioSceneChunkResponse = serde_json::from_slice(&auto_raw).unwrap();
        assert_eq!(chunk_auto.lod_tier, chunk_auto.lod_summary.recommended_tier);
        assert!(chunk_auto.elements.iter().all(|e| e.yaw_rad.is_finite()));

        // Out-of-range offset > total_elements -> empty elements, has_more == false, next_offset == None, echoes offset
        let (st_oor, _, oor_raw) =
            http_call(s.addr, Method::GET, "/api/studio/scene/chunks?offset=9999&limit=5", Some(&s.viewer_tok), None).await;
        assert_eq!(st_oor, StatusCode::OK);
        let chunk_oor: StudioSceneChunkResponse = serde_json::from_slice(&oor_raw).unwrap();
        assert_eq!(chunk_oor.offset, 9999);
        assert!(chunk_oor.elements.is_empty());
        assert!(!chunk_oor.has_more);
        assert_eq!(chunk_oor.next_offset, None);
    }

    #[test]
    fn phase7_ui_gpu_instancing_lod_and_yaw_static_contract() {
        assert!(STUDIO_APP_HTML.contains("id=\"add-yaw\""));
        assert!(STUDIO_APP_HTML.contains("id=\"lod-mode-select\""));
        assert!(STUDIO_APP_HTML.contains("id=\"lod-hud-badge\""));
        assert!(STUDIO_APP_JS.contains("drawArraysInstanced"));
        assert!(STUDIO_APP_JS.contains("vertexAttribDivisor"));
        assert!(STUDIO_APP_JS.contains("streamSceneChunks"));
        assert!(STUDIO_APP_JS.contains("sceneStreamSeq"));
        assert!(STUDIO_APP_JS.contains("/api/studio/scene/chunks"));
        assert!(STUDIO_APP_JS.contains("rotateBoxPointZ"));
        assert!(STUDIO_APP_JS.contains("edit-yaw"));
        assert!(STUDIO_APP_JS.contains("yaw_deg"));
    }

    async fn mcp_post(addr: SocketAddr, bearer: Option<&str>, payload: serde_json::Value) -> (StatusCode, HeaderMap, Vec<u8>) {
        let raw = serde_json::to_string(&payload).unwrap();
        http_call(addr, Method::POST, "/api/studio/mcp", bearer, Some(&raw)).await
    }

    #[tokio::test]
    async fn phase8_mcp_http_protocol_rbac_tools_resources_and_ws_events() {
        let s = spawn_test_studio().await;

        // 1. Unauthenticated MCP request rejected with 401
        let init_req = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
        let (st_unauth, _, _) = mcp_post(s.addr, None, init_req.clone()).await;
        assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

        // 2. Initialize + notification (202 Accepted) + tools/list + resources/list
        let (st_init, hdrs_init, body_init) = mcp_post(s.addr, Some(&s.viewer_tok), init_req).await;
        assert_eq!(st_init, StatusCode::OK);
        assert_eq!(hdrs_init.get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"));
        let init_json: serde_json::Value = serde_json::from_slice(&body_init).unwrap();
        assert_eq!(init_json["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init_json["result"]["serverInfo"]["name"], MCP_SERVER_NAME);

        let notif_req = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let (st_notif, _, body_notif) = mcp_post(s.addr, Some(&s.viewer_tok), notif_req).await;
        assert_eq!(st_notif, StatusCode::ACCEPTED);
        assert!(body_notif.is_empty());

        let (st_list, _, body_list) =
            mcp_post(s.addr, Some(&s.viewer_tok), serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}))
                .await;
        assert_eq!(st_list, StatusCode::OK);
        let list_json: serde_json::Value = serde_json::from_slice(&body_list).unwrap();
        let tools = list_json["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_view_filters"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_color_fill_schemes"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_model_groups"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_2d_detailing"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_custom_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_export_custom_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_view_template"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_configure_shared_coordinates"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_area_plan"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_assembly"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_quantity_takeoff"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_validate_ifc4"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_datums"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_level"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_place_hosted_opening"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_detect_rooms"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_room_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_wall_joins"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_curtain_wall"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_curtain_wall_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_stair"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_stair_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_framing_bay"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_structural_framing_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_roof"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_roof_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_mep_run"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_mep_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_sheet"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_sheet_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_rebar_cage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_rebar_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_toposurface"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_building_pad"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_site_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_schedule_task_4d"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_cost_rate"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_4d5d_schedule"));
        assert!(tools.iter().all(|t| t["inputSchema"].is_object() && t["annotations"].is_object()));

        // 3. Resources list & read
        let (st_rlist, _, body_rlist) =
            mcp_post(s.addr, Some(&s.viewer_tok), serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {}}))
                .await;
        assert_eq!(st_rlist, StatusCode::OK);
        let rlist_json: serde_json::Value = serde_json::from_slice(&body_rlist).unwrap();
        assert_eq!(rlist_json["result"]["resources"].as_array().unwrap().len(), 4);

        let (st_rread, _, body_rread) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {"uri": "revcraft://studio/spec"}}),
        )
        .await;
        assert_eq!(st_rread, StatusCode::OK);
        let rread_json: serde_json::Value = serde_json::from_slice(&body_rread).unwrap();
        let spec_text = rread_json["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(spec_text.contains(MCP_PROTOCOL_VERSION));

        // 4. Viewer blocked from Editor mutation with structured FORBIDDEN_ROLE error
        let create_args = serde_json::json!({
            "category": "Wall",
            "x_m": 12.0, "y_m": 12.0, "z_m": 0.0,
            "length_x_m": 4.0, "width_y_m": 0.25, "height_z_m": 3.0,
            "yaw_deg": 30.0
        });
        let (st_forbid, _, body_forbid) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "revcraft_create_element", "arguments": create_args}}),
        )
        .await;
        assert_eq!(st_forbid, StatusCode::OK);
        let forbid_json: serde_json::Value = serde_json::from_slice(&body_forbid).unwrap();
        assert_eq!(forbid_json["result"]["isError"], true);
        assert_eq!(forbid_json["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

        // 5. Subscribe to WS events and run Editor MCP create -> update -> clash -> export -> undo -> redo -> delete -> sync
        let mut rx = s.state.studio_events.subscribe();

        let (_, _, body_create) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "revcraft_create_element", "arguments": create_args}}),
        )
        .await;
        let create_json: serde_json::Value = serde_json::from_slice(&body_create).unwrap();
        assert_eq!(create_json["result"]["isError"], false);
        let new_id = create_json["result"]["structuredContent"]["id"].as_u64().unwrap() as u32;
        assert!(new_id > 0);

        // Verify live WS broadcast included both element_created and mcp_tool_called
        let mut saw_mcp_event = false;
        while let Ok(ev) = rx.try_recv() {
            if ev.event_type == "mcp_tool_called" && ev.element_id == Some(new_id) {
                saw_mcp_event = true;
            }
        }
        assert!(saw_mcp_event, "expected mcp_tool_called WS event for MCP create");

        // Update both geometry + metadata in one MCP call
        let (_, _, body_upd) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {"name": "revcraft_update_element", "arguments": {"element_id": new_id, "yaw_deg": 45.0, "mark": "MCP-W1", "comments": "AI-authored"}}
            }),
        )
        .await;
        let upd_json: serde_json::Value = serde_json::from_slice(&body_upd).unwrap();
        assert_eq!(upd_json["result"]["isError"], false);
        assert_eq!(upd_json["result"]["structuredContent"]["metadata"]["mark"], "MCP-W1");

        // Filtered scene query finds our AI-authored element
        let (_, _, body_scene) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 8, "method": "tools/call",
                "params": {"name": "revcraft_get_scene", "arguments": {"category": "Wall", "search": "MCP-W1", "limit": 10}}
            }),
        )
        .await;
        let scene_json: serde_json::Value = serde_json::from_slice(&body_scene).unwrap();
        assert_eq!(scene_json["result"]["structuredContent"]["returned"], 1);

        // Export IFC4 & native .rvt metadata via MCP
        let (_, _, body_ifc) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": {"name": "revcraft_export_model", "arguments": {"format": "ifc4"}}
            }),
        )
        .await;
        let ifc_json: serde_json::Value = serde_json::from_slice(&body_ifc).unwrap();
        assert!(ifc_json["result"]["structuredContent"]["content"].as_str().unwrap().contains("ISO-10303-21"));

        let (_, _, body_rvt) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": {"name": "revcraft_export_model", "arguments": {"format": "rvt"}}
            }),
        )
        .await;
        let rvt_json: serde_json::Value = serde_json::from_slice(&body_rvt).unwrap();
        assert_eq!(rvt_json["result"]["structuredContent"]["sha256"].as_str().unwrap().len(), 64);

        // Delete + cloud sync
        let (_, _, body_del) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 11, "method": "tools/call",
                "params": {"name": "revcraft_delete_element", "arguments": {"element_id": new_id}}
            }),
        )
        .await;
        let del_json: serde_json::Value = serde_json::from_slice(&body_del).unwrap();
        assert_eq!(del_json["result"]["isError"], false);
        assert_eq!(del_json["result"]["structuredContent"]["deleted_id"], new_id);

        let (_, _, body_sync) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 12, "method": "tools/call",
                "params": {"name": "revcraft_cloud_sync", "arguments": {}}
            }),
        )
        .await;
        let sync_json: serde_json::Value = serde_json::from_slice(&body_sync).unwrap();
        assert_eq!(sync_json["result"]["isError"], false);
        assert!(sync_json["result"]["structuredContent"]["revision"].as_u64().unwrap() >= 1);
    }

    #[tokio::test]
    async fn phase8_mcp_adversarial_jsonrpc_and_structured_errors() {
        let s = spawn_test_studio().await;

        // Invalid JSON -> JSON-RPC -32700 Parse error
        let (st_parse, _, body_parse) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some("{not-json")).await;
        assert_eq!(st_parse, StatusCode::OK);
        let parse_json: serde_json::Value = serde_json::from_slice(&body_parse).unwrap();
        assert_eq!(parse_json["error"]["code"], -32700);

        // Unknown method -> -32601
        let (_, _, body_meth) =
            mcp_post(s.addr, Some(&s.viewer_tok), serde_json::json!({"jsonrpc": "2.0", "id": 20, "method": "nonexistent/method"})).await;
        let meth_json: serde_json::Value = serde_json::from_slice(&body_meth).unwrap();
        assert_eq!(meth_json["error"]["code"], -32601);

        // Unknown argument key rejected with UNKNOWN_FIELD + suggestion
        let (_, _, body_unk) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": {"name": "revcraft_get_scene", "arguments": {"bogus_key": 1}}}),
        )
        .await;
        let unk_json: serde_json::Value = serde_json::from_slice(&body_unk).unwrap();
        assert_eq!(unk_json["result"]["isError"], true);
        assert_eq!(unk_json["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");
        assert_eq!(unk_json["result"]["structuredContent"]["error"]["field"], "bogus_key");

        // Direct read_only mode blocks mutations even for Admin
        let ro_resp = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({"jsonrpc": "2.0", "id": 22, "method": "tools/call", "params": {"name": "revcraft_delete_element", "arguments": {"element_id": 2001}}}),
        )
        .await
        .unwrap();
        assert_eq!(ro_resp["result"]["isError"], true);
        assert_eq!(ro_resp["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
    }

    #[tokio::test]
    async fn phase8_mcp_remaining_tools_cobie_atomic_update_and_api_key_rbac() {
        let s = spawn_test_studio().await;

        // 1. Verify X-API-Key RBAC on POST /api/studio/mcp (Viewer key allowed for read, denied for edit, revoked -> 401)
        let (st_ro, _, ro_body) = http_call_with_headers(
            s.addr,
            Method::POST,
            "/api/studio/mcp",
            None,
            Some(&s.valid_api_key),
            Some(r#"{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"revcraft_list_families","arguments":{}}}"#),
        )
        .await;
        assert_eq!(st_ro, StatusCode::OK);
        let ro_json: serde_json::Value = serde_json::from_slice(&ro_body).unwrap();
        assert_eq!(ro_json["result"]["isError"], false);
        assert!(ro_json["result"]["structuredContent"]["total_families"].as_u64().unwrap() >= 5);

        let (st_mut, _, mut_body) = http_call_with_headers(
            s.addr,
            Method::POST,
            "/api/studio/mcp",
            None,
            Some(&s.valid_api_key),
            Some(
                r#"{"jsonrpc":"2.0","id":102,"method":"tools/call","params":{"name":"revcraft_undo_redo","arguments":{"action":"undo"}}}"#,
            ),
        )
        .await;
        assert_eq!(st_mut, StatusCode::OK);
        let mut_json: serde_json::Value = serde_json::from_slice(&mut_body).unwrap();
        assert_eq!(mut_json["result"]["isError"], true);
        assert_eq!(mut_json["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

        let (st_rev, _, _) = http_call_with_headers(
            s.addr,
            Method::POST,
            "/api/studio/mcp",
            None,
            Some(&s.revoked_api_key),
            Some(r#"{"jsonrpc":"2.0","id":1020,"method":"ping"}"#),
        )
        .await;
        assert_eq!(st_rev, StatusCode::UNAUTHORIZED);

        // 2. Notification returns 202 Accepted with nosniff + no-store
        let (st_notif, hdrs_notif, _) =
            mcp_post(s.addr, Some(&s.viewer_tok), serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        assert_eq!(st_notif, StatusCode::ACCEPTED);
        assert_eq!(hdrs_notif.get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"));

        // 3. Invalid JSON-RPC id type (object/bool) rejected with -32600
        let (_, _, body_bad_id) =
            mcp_post(s.addr, Some(&s.viewer_tok), serde_json::json!({"jsonrpc": "2.0", "id": {"bad": 1}, "method": "ping"})).await;
        let bad_id_json: serde_json::Value = serde_json::from_slice(&body_bad_id).unwrap();
        assert_eq!(bad_id_json["error"]["code"], -32600);

        // 4. Strict typed extractors reject wrong JSON types with INVALID_TYPE
        let (_, _, body_bad_type) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 103, "method": "tools/call", "params": {"name": "revcraft_get_scene", "arguments": {"limit": "not-an-int"}}}),
        )
        .await;
        let bad_type_json: serde_json::Value = serde_json::from_slice(&body_bad_type).unwrap();
        assert_eq!(bad_type_json["result"]["isError"], true);
        assert_eq!(bad_type_json["result"]["structuredContent"]["error"]["code"], "INVALID_TYPE");
        assert_eq!(bad_type_json["result"]["structuredContent"]["error"]["field"], "limit");

        // 5. Read-only analytics, schedule QTO (summary), clashes, BCF pins, collaboration, all export formats incl. 10-sheet COBie
        for (id, tool, args) in [
            (110, "revcraft_get_schedule_qto", serde_json::json!({"include_rows": false})),
            (111, "revcraft_detect_clashes", serde_json::json!({"tolerance_m": 0.05, "limit": 20})),
            (112, "revcraft_list_bcf_pins", serde_json::json!({})),
            (113, "revcraft_get_collaboration", serde_json::json!({})),
            (114, "revcraft_get_analytics", serde_json::json!({})),
        ] {
            let (_, _, b) = mcp_post(
                s.addr,
                Some(&s.viewer_tok),
                serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}}),
            )
            .await;
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["result"]["isError"], false, "tool {tool} failed: {v}");
        }

        for fmt in ["dxf", "svg", "schedule_csv", "clash_csv", "cobie"] {
            let (_, _, b) = mcp_post(
                s.addr,
                Some(&s.viewer_tok),
                serde_json::json!({"jsonrpc": "2.0", "id": 120, "method": "tools/call", "params": {"name": "revcraft_export_model", "arguments": {"format": fmt}}}),
            )
            .await;
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["result"]["isError"], false, "export {fmt} failed: {v}");
            if fmt == "cobie" {
                assert_eq!(v["result"]["structuredContent"]["sheet_count"], 10);
                let sheets = v["result"]["structuredContent"]["sheets"].as_object().unwrap();
                assert!(sheets.contains_key("Coordinate"));
                assert!(sheets.contains_key("Facility"));
            }
        }

        // 6. BCF pin creation & clash sync
        let (_, _, b_pin) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 130, "method": "tools/call",
                "params": {"name": "revcraft_create_bcf_pin", "arguments": {"title": "MCP QA Pin", "pin_m": [1.0, 2.0, 3.0], "kind": "Design", "priority": "Medium"}}
            }),
        )
        .await;
        let pin_json: serde_json::Value = serde_json::from_slice(&b_pin).unwrap();
        assert_eq!(pin_json["result"]["isError"], false);

        let (_, _, b_csync) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 131, "method": "tools/call",
                "params": {"name": "revcraft_sync_clashes_bcf", "arguments": {"tolerance_m": 0.0, "max_create": 10}}
            }),
        )
        .await;
        let csync_json: serde_json::Value = serde_json::from_slice(&b_csync).unwrap();
        assert_eq!(csync_json["result"]["isError"], false);

        // 7. Family upsert (create + update + apply_to_instances) + undo/redo
        let (_, _, b_fcreate) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 140, "method": "tools/call",
                "params": {"name": "revcraft_upsert_family", "arguments": {"name": "MCP Acoustic Wall", "category": "Wall", "default_dims_m": [4.0, 0.25, 3.0], "unit_cost_usd": 220.0, "fire_rating": "2HR"}}
            }),
        )
        .await;
        let fcreate_json: serde_json::Value = serde_json::from_slice(&b_fcreate).unwrap();
        assert_eq!(fcreate_json["result"]["isError"], false);
        let fam_id = fcreate_json["result"]["structuredContent"]["id"].as_u64().unwrap() as u32;

        let (_, _, b_el) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 141, "method": "tools/call",
                "params": {"name": "revcraft_create_element", "arguments": {"category": "Wall", "type_id": fam_id, "x_m": 20.0, "y_m": 20.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.25, "height_z_m": 3.0}}
            }),
        )
        .await;
        let el_id =
            serde_json::from_slice::<serde_json::Value>(&b_el).unwrap()["result"]["structuredContent"]["id"].as_u64().unwrap() as u32;

        let (_, _, b_fupd) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 142, "method": "tools/call",
                "params": {"name": "revcraft_upsert_family", "arguments": {"family_id": fam_id, "default_dims_m": [5.0, 0.3, 3.2], "apply_to_instances": true}}
            }),
        )
        .await;
        let fupd_json: serde_json::Value = serde_json::from_slice(&b_fupd).unwrap();
        assert_eq!(fupd_json["result"]["isError"], false);
        assert_eq!(fupd_json["result"]["structuredContent"]["instance_count"], 1);

        // 8. Atomic revcraft_update_element: failed metadata (nonexistent type_id) must NOT mutate geometry
        let before_scene = get_studio_scene_inner(&s.state).unwrap();
        let before_x = before_scene.elements.iter().find(|e| e.id == el_id).unwrap().bbox_min_m[0];
        let (_, _, b_atom) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 143, "method": "tools/call",
                "params": {"name": "revcraft_update_element", "arguments": {"element_id": el_id, "x_m": 99.0, "type_id": 999999}}
            }),
        )
        .await;
        let atom_json: serde_json::Value = serde_json::from_slice(&b_atom).unwrap();
        assert_eq!(atom_json["result"]["isError"], true);
        let after_scene = get_studio_scene_inner(&s.state).unwrap();
        let after_x = after_scene.elements.iter().find(|e| e.id == el_id).unwrap().bbox_min_m[0];
        assert!((after_x - before_x).abs() < 1e-6, "geometry must remain unchanged when metadata validation fails");

        // 9. Undo + Redo via MCP
        let (_, _, b_undo) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 144, "method": "tools/call", "params": {"name": "revcraft_undo_redo", "arguments": {"action": "undo"}}}),
        )
        .await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_undo).unwrap()["result"]["isError"], false);

        let (_, _, b_redo) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({"jsonrpc": "2.0", "id": 145, "method": "tools/call", "params": {"name": "revcraft_undo_redo", "arguments": {"action": "redo"}}}),
        )
        .await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_redo).unwrap()["result"]["isError"], false);
    }

    #[test]
    fn phase8_ui_mcp_tab_and_live_activity_static_contract() {
        assert!(STUDIO_APP_HTML.contains("data-tab=\"mcp\""));
        assert!(STUDIO_APP_HTML.contains("id=\"tab-mcp\""));
        assert!(STUDIO_APP_JS.contains("/api/studio/mcp"));
        assert!(STUDIO_APP_JS.contains("mcp_tool_called"));
        assert!(STUDIO_APP_JS.contains("probeMcpTools"));
        assert!(STUDIO_APP_JS.contains("REVCRAFT_STUDIO_TOKEN"));
        assert!(!STUDIO_APP_JS.contains("innerHTML"));
    }

    #[tokio::test]
    async fn studio_engineering_summary_http_and_mcp_rbac_and_validation() {
        let s = spawn_test_studio().await;

        // 1. Unauthenticated HTTP & MCP requests -> 401
        let (st_unauth, _, _) = http_call(s.addr, Method::GET, "/api/studio/engineering/summary", None, None).await;
        assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);
        let (st_mcp_unauth, _, _) = mcp_post(
            s.addr,
            None,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 200,
                "method": "tools/call",
                "params": { "name": "revcraft_run_engineering_analysis", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_mcp_unauth, StatusCode::UNAUTHORIZED);

        // 2. Truly empty default query with Viewer token -> 200 OK, generate_saf_xlsx defaults to false (0 bytes)
        let (st_def, _, body_def) = http_call(s.addr, Method::GET, "/api/studio/engineering/summary", Some(&s.viewer_tok), None).await;
        assert_eq!(st_def, StatusCode::OK);
        let rep_def: revcraft_engineering::StudioEngineeringSuiteReport = serde_json::from_slice(&body_def).unwrap();
        assert!(rep_def.bridged_levels >= 1);
        assert!(rep_def.bridged_walls >= 1);
        assert_eq!(rep_def.saf_xlsx_bytes, 0);
        assert!(rep_def.bem_eui_kwh_m2_yr.is_finite());
        assert!(rep_def.qto_grand_total_usd.is_finite());

        // 3. Explicit query overrides with Viewer token -> 200 OK with in-memory SAF XLSX > 0 bytes
        let (st_ok, _, body_ok) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/engineering/summary?design_code=ec2&support_type=pinned&structural_walls=true&fea_slab_pressure_kpa=6.5&mep_supply_head_m=45&generate_saf_xlsx=true",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        let rep: revcraft_engineering::StudioEngineeringSuiteReport = serde_json::from_slice(&body_ok).unwrap();
        assert!(rep.bridged_levels >= 1);
        assert!(rep.bridged_walls >= 1);
        assert!(rep.saf_xlsx_bytes > 0);
        assert!(rep.bem_eui_kwh_m2_yr.is_finite());
        assert!(rep.qto_grand_total_usd.is_finite());

        // 4. Full invalid HTTP query parameter matrix -> 400 BAD_REQUEST with non-empty message
        for bad_qs in [
            "design_code=unknown",
            "support_type=floating",
            "saf_snap_tol_m=9.0",
            "fea_beam_udl_kn_m=999.0",
            "fea_beam_udl_kn_m=NaN",
            "fea_slab_pressure_kpa=-5.0",
            "fea_slab_pressure_kpa=250.0",
            "mep_supply_head_m=2.0",
            "qto_cci=0.01",
            "default_wall_assembly=%20%20",
            "structural_walls=maybe",
            "generate_saf_xlsx=yes",
            "designCode=ec2",
        ] {
            let (st_bad, _, body_bad) =
                http_call(s.addr, Method::GET, &format!("/api/studio/engineering/summary?{bad_qs}"), Some(&s.viewer_tok), None).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for query '{bad_qs}'");
            assert!(!body_bad.is_empty(), "expected non-empty error body for query '{bad_qs}'");
        }

        // 5. MCP tool `revcraft_run_engineering_analysis` works for Viewer (read-only)
        let (st_mcp, _, b_mcp) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 201,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_run_engineering_analysis",
                    "arguments": {
                        "design_code": "both",
                        "support_type": "rigid",
                        "structural_walls": true,
                        "default_wall_assembly": "ShearWall_RC_250",
                        "mep_supply_head_m": 40.0
                    }
                }
            }),
        )
        .await;
        assert_eq!(st_mcp, StatusCode::OK);
        let mcp_val: serde_json::Value = serde_json::from_slice(&b_mcp).unwrap();
        assert_eq!(mcp_val["result"]["isError"], false);
        assert!(mcp_val["result"]["structuredContent"]["bridged_walls"].as_u64().unwrap() >= 1);
        assert_eq!(mcp_val["result"]["structuredContent"]["saf_xlsx_bytes"].as_u64().unwrap(), 0);

        // 6. MCP negative tests: unknown key (`UNKNOWN_FIELD`), invalid enum (`INVALID_PARAM_VALUE`), and out-of-range numeric (`OUT_OF_RANGE`)
        for (req_id, args, expected_code) in [
            (202, serde_json::json!({ "unknown_param": 123 }), "UNKNOWN_FIELD"),
            (203, serde_json::json!({ "design_code": "invalid_code" }), "INVALID_PARAM_VALUE"),
            (204, serde_json::json!({ "mep_supply_head_m": 2.0 }), "OUT_OF_RANGE"),
            (205, serde_json::json!({ "fea_slab_pressure_kpa": -5.0 }), "OUT_OF_RANGE"),
        ] {
            let (st_err, _, b_err) = mcp_post(
                s.addr,
                Some(&s.viewer_tok),
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "tools/call",
                    "params": {
                        "name": "revcraft_run_engineering_analysis",
                        "arguments": args
                    }
                }),
            )
            .await;
            assert_eq!(st_err, StatusCode::OK);
            let mcp_err: serde_json::Value = serde_json::from_slice(&b_err).unwrap();
            assert_eq!(mcp_err["result"]["isError"], true);
            let err_obj = &mcp_err["result"]["structuredContent"]["error"];
            assert_eq!(err_obj["code"], expected_code);
            assert!(err_obj["message"].as_str().is_some_and(|m| !m.is_empty()));
            assert!(err_obj["suggestion"].as_str().is_some_and(|m| !m.is_empty()));
        }
    }

    #[tokio::test]
    async fn studio_sheets_and_parametric_constraints_http_and_mcp_e2e() {
        let s = spawn_test_studio().await;

        // 1. Unauthenticated requests rejected with 401
        let (st_pdf_unauth, _, _) = http_call(s.addr, Method::GET, "/api/studio/sheets/pdf", None, None).await;
        assert_eq!(st_pdf_unauth, StatusCode::UNAUTHORIZED);
        let (st_svg_unauth, _, _) = http_call(s.addr, Method::GET, "/api/studio/sheets/hlr-svg", None, None).await;
        assert_eq!(st_svg_unauth, StatusCode::UNAUTHORIZED);
        let (st_con_unauth, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/constraints/solve",
            None,
            Some(r#"{"constraints":[{"kind":"pin","id":"p1","element_id":"el-2001"}]}"#),
        )
        .await;
        assert_eq!(st_con_unauth, StatusCode::UNAUTHORIZED);

        // 2. Vector PDF 1.7 architectural sheets (plan + HLR section) & ISO 128 HLR SVG
        let (st_pdf, hdr_pdf, body_pdf) = http_call(s.addr, Method::GET, "/api/studio/sheets/pdf", Some(&s.viewer_tok), None).await;
        assert_eq!(st_pdf, StatusCode::OK);
        assert!(hdr_pdf.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("application/pdf")));
        assert!(body_pdf.starts_with(b"%PDF-1.7"));

        let (st_pdf_hlr, _, body_pdf_hlr) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/sheets/pdf?view=section-aa&sheet_size=a1&show_hidden=true",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_pdf_hlr, StatusCode::OK);
        assert!(body_pdf_hlr.starts_with(b"%PDF-1.7"));

        let (st_svg, hdr_svg, body_svg) =
            http_call(s.addr, Method::GET, "/api/studio/sheets/hlr-svg?view=north&show_hidden=true", Some(&s.viewer_tok), None).await;
        assert_eq!(st_svg, StatusCode::OK);
        assert!(hdr_svg.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("image/svg+xml")));
        assert!(String::from_utf8(body_svg).unwrap().trim_start().starts_with("<svg"));

        // Invalid sheet query params rejected with 400
        for bad_q in
            ["/api/studio/sheets/pdf?view=bogus", "/api/studio/sheets/pdf?sheet_size=poster", "/api/studio/sheets/hlr-svg?unknownKey=1"]
        {
            let (st_bad, _, _) = http_call(s.addr, Method::GET, bad_q, Some(&s.viewer_tok), None).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad_q}");
        }

        // 3. Parametric constraint solver HTTP: Viewer dry-run OK, Viewer apply 403, Editor apply OK + Undo
        let solve_payload = serde_json::json!({
            "constraints": [
                { "kind": "pin", "id": "pin-col1", "element_id": "el-2008" },
                {
                    "kind": "offset",
                    "id": "col-spacing",
                    "reference_id": "el-2008",
                    "target_id": "el-2009",
                    "axis": "x",
                    "reference_face": "center",
                    "target_face": "center",
                    "offset_m": 6.0
                }
            ],
            "apply": false
        });
        let (st_dry, _, b_dry) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.viewer_tok), Some(&solve_payload.to_string())).await;
        assert_eq!(st_dry, StatusCode::OK);
        let dry: StudioConstraintSolveResponse = serde_json::from_slice(&b_dry).unwrap();
        assert!(!dry.applied);
        assert!(dry.report.converged);
        assert_eq!(dry.report.moved_elements.len(), 1);
        assert_eq!(dry.report.moved_elements[0].element_id, "el-2009");

        let mut apply_payload = solve_payload.clone();
        apply_payload["apply"] = serde_json::json!(true);
        let (st_forbid, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.viewer_tok), Some(&apply_payload.to_string())).await;
        assert_eq!(st_forbid, StatusCode::FORBIDDEN);

        // Workset lease held by another user blocks apply with 409 Conflict
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", now, 300).unwrap();
        let (st_locked, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.admin_tok), Some(&apply_payload.to_string())).await;
        assert_eq!(st_locked, StatusCode::CONFLICT);
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", false, now).unwrap();

        // Editor/Admin apply succeeds and can be undone in 1 step (verify real coordinate rollback)
        let orig_2009_min_x = s.state.writer.read().unwrap().elements.iter().find(|e| e.id == 2009).unwrap().bbox.min[0];
        let (st_apply, _, b_apply) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.admin_tok), Some(&apply_payload.to_string())).await;
        assert_eq!(st_apply, StatusCode::OK);
        let applied: StudioConstraintSolveResponse = serde_json::from_slice(&b_apply).unwrap();
        assert!(applied.applied);
        assert_eq!(applied.applied_count, 1);
        let moved_2009_min_x = s.state.writer.read().unwrap().elements.iter().find(|e| e.id == 2009).unwrap().bbox.min[0];
        assert!((moved_2009_min_x - orig_2009_min_x).abs() > 1e-3, "expected el-2009 to move on apply");

        let (st_undo, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_undo, StatusCode::OK);
        let undone_2009_min_x = s.state.writer.read().unwrap().elements.iter().find(|e| e.id == 2009).unwrap().bbox.min[0];
        assert!((undone_2009_min_x - orig_2009_min_x).abs() < 1e-6, "expected 1-step Undo to restore el-2009");

        // Malformed / unknown-key constraint payload rejected with 422 (Axum Json) & empty constraints with 400
        let (st_unk_con, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/constraints/solve",
            Some(&s.viewer_tok),
            Some(r#"{"constraints":[],"unknownField":true}"#),
        )
        .await;
        assert_eq!(st_unk_con, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_empty_con, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.viewer_tok), Some(r#"{"constraints":[]}"#)).await;
        assert_eq!(st_empty_con, StatusCode::BAD_REQUEST);

        // Conflicting constraints with apply=true fail closed with 422
        let conflict_payload = serde_json::json!({
            "constraints": [
                { "kind": "pin", "id": "p1", "element_id": "el-2008" },
                { "kind": "pin", "id": "p2", "element_id": "el-2009" },
                { "kind": "locked_dimension", "id": "bad-d", "element_a": "el-2008", "element_b": "el-2009", "axis": "x", "distance_m": 2.0 }
            ],
            "apply": true
        });
        let (st_conf, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/constraints/solve", Some(&s.admin_tok), Some(&conflict_payload.to_string())).await;
        assert_eq!(st_conf, StatusCode::UNPROCESSABLE_ENTITY);

        // 4. MCP tools: revcraft_export_architectural_sheet & revcraft_solve_parametric_constraints
        let (st_m1, _, b_m1) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 301,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_export_architectural_sheet",
                    "arguments": { "format": "pdf", "view": "plan", "sheet_size": "a3" }
                }
            }),
        )
        .await;
        assert_eq!(st_m1, StatusCode::OK);
        let m1: serde_json::Value = serde_json::from_slice(&b_m1).unwrap();
        assert_eq!(m1["result"]["isError"], false);
        assert_eq!(m1["result"]["structuredContent"]["pdf_header_valid"], true);

        // MCP SVG preview happy-path & constraint solver dry-run happy-path
        let (st_m1_svg, _, b_m1_svg) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3011,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_export_architectural_sheet",
                    "arguments": { "format": "svg", "view": "north", "show_hidden": true, "include_svg_preview": true }
                }
            }),
        )
        .await;
        assert_eq!(st_m1_svg, StatusCode::OK);
        let m1_svg: serde_json::Value = serde_json::from_slice(&b_m1_svg).unwrap();
        assert_eq!(m1_svg["result"]["isError"], false);
        assert_eq!(m1_svg["result"]["structuredContent"]["svg_root_valid"], true);

        let (st_m1_con, _, b_m1_con) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3012,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_solve_parametric_constraints",
                    "arguments": solve_payload
                }
            }),
        )
        .await;
        assert_eq!(st_m1_con, StatusCode::OK);
        let m1_con: serde_json::Value = serde_json::from_slice(&b_m1_con).unwrap();
        assert_eq!(m1_con["result"]["isError"], false);
        assert_eq!(m1_con["result"]["structuredContent"]["report"]["converged"], true);

        // MCP Viewer apply=true -> FORBIDDEN; --read-only apply=true -> READ_ONLY_BLOCKED
        let (st_m2, _, b_m2) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 302,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_solve_parametric_constraints",
                    "arguments": apply_payload
                }
            }),
        )
        .await;
        assert_eq!(st_m2, StatusCode::OK);
        let m2: serde_json::Value = serde_json::from_slice(&b_m2).unwrap();
        assert_eq!(m2["result"]["isError"], true);
        assert_eq!(m2["result"]["structuredContent"]["error"]["code"], "FORBIDDEN");

        let ro_resp = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 303,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_solve_parametric_constraints",
                    "arguments": apply_payload
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_resp["result"]["isError"], true);
        assert_eq!(ro_resp["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
    }

    #[tokio::test]
    async fn studio_datums_levels_grids_and_hosted_openings_e2e() {
        let s = spawn_test_studio().await;

        // 1. GET /api/studio/datums (Viewer+) returns seeded levels, grids, and 4 grid-grid intersections
        let (st_dat, _, b_dat) = http_call(s.addr, Method::GET, "/api/studio/datums", Some(&s.viewer_tok), None).await;
        assert_eq!(st_dat, StatusCode::OK, "datums GET failed: {}", String::from_utf8_lossy(&b_dat));
        let dat: serde_json::Value = serde_json::from_slice(&b_dat).unwrap();
        assert_eq!(dat["levels"].as_array().unwrap().len(), 2);
        assert_eq!(dat["grids"].as_array().unwrap().len(), 4);
        assert_eq!(dat["intersections"].as_array().unwrap().len(), 4);

        // 2. POST /api/studio/levels (Viewer forbidden -> 403; Admin -> 201 + Undo/Redo)
        let lvl_payload = serde_json::json!({ "name": "Level 3", "elevation_m": 7.2, "building_story": true }).to_string();
        let (st_lv_forb, _, _) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.viewer_tok), Some(&lvl_payload)).await;
        assert_eq!(st_lv_forb, StatusCode::FORBIDDEN);

        let (st_lv_ok, _, b_lv_ok) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.admin_tok), Some(&lvl_payload)).await;
        assert_eq!(st_lv_ok, StatusCode::CREATED, "create level failed: {}", String::from_utf8_lossy(&b_lv_ok));
        let lv_created: serde_json::Value = serde_json::from_slice(&b_lv_ok).unwrap();
        assert_eq!(lv_created["level"]["name"], "Level 3");

        // Duplicate level name -> 409 Conflict
        let (st_lv_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.admin_tok), Some(&lvl_payload)).await;
        assert_eq!(st_lv_dup, StatusCode::CONFLICT);

        // 3. PATCH /api/studio/levels/1001 shifts Level 1 by +0.5m and propagates Z to hosted elements with 1-step Undo
        let (st_sc0, _, b_sc0) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc0, StatusCode::OK);
        let sc0: serde_json::Value = serde_json::from_slice(&b_sc0).unwrap();
        let wall_before_z =
            sc0["elements"].as_array().unwrap().iter().find(|e| e["id"] == 2001).unwrap()["bbox_min_m"][2].as_f64().unwrap();

        let patch_lvl = serde_json::json!({ "elevation_m": 0.5, "propagate_elements": true }).to_string();
        let (st_lv_patch, _, b_lv_patch) =
            http_call(s.addr, Method::PATCH, "/api/studio/levels/1001", Some(&s.admin_tok), Some(&patch_lvl)).await;
        assert_eq!(st_lv_patch, StatusCode::OK, "patch level failed: {}", String::from_utf8_lossy(&b_lv_patch));
        let lv_patched: serde_json::Value = serde_json::from_slice(&b_lv_patch).unwrap();
        assert!((lv_patched["delta_z_m"].as_f64().unwrap() - 0.5).abs() < 1e-6);
        assert!(lv_patched["propagated_element_ids"].as_array().unwrap().iter().any(|v| v == 2001));

        let (_, _, b_sc1) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc1: serde_json::Value = serde_json::from_slice(&b_sc1).unwrap();
        let wall_after_z = sc1["elements"].as_array().unwrap().iter().find(|e| e["id"] == 2001).unwrap()["bbox_min_m"][2].as_f64().unwrap();
        assert!((wall_after_z - (wall_before_z + 0.5)).abs() < 1e-3);

        // Undo reverts both Level 1 elevation and wall 2001 Z in 1 step
        let (st_undo1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_undo1, StatusCode::OK);
        let (_, _, b_sc2) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc2: serde_json::Value = serde_json::from_slice(&b_sc2).unwrap();
        let wall_reverted_z =
            sc2["elements"].as_array().unwrap().iter().find(|e| e["id"] == 2001).unwrap()["bbox_min_m"][2].as_f64().unwrap();
        assert!((wall_reverted_z - wall_before_z).abs() < 1e-3);

        // 4. POST /api/studio/grids creates Grid C at x=5.0m and computes new intersections (4 -> 6)
        let grid_payload = serde_json::json!({
            "label": "C",
            "start_m": [5.0, -1.0],
            "end_m": [5.0, 9.0]
        })
        .to_string();
        let (st_gr_ok, _, b_gr_ok) = http_call(s.addr, Method::POST, "/api/studio/grids", Some(&s.admin_tok), Some(&grid_payload)).await;
        assert_eq!(st_gr_ok, StatusCode::CREATED, "create grid failed: {}", String::from_utf8_lossy(&b_gr_ok));
        let gr_created: serde_json::Value = serde_json::from_slice(&b_gr_ok).unwrap();
        assert_eq!(gr_created["intersections"].as_array().unwrap().len(), 6);

        // 5. POST /api/studio/openings places a Wall-hosted Window on Wall 2001, rejects out-of-bounds & overlap,
        //    and propagates when Wall 2001 translates via PATCH /api/studio/elements/2001
        let bad_open = serde_json::json!({
            "host_wall_id": 2001,
            "category": "Window",
            "offset_along_wall_m": 9.5,
            "sill_height_m": 0.9,
            "width_m": 2.0,
            "height_m": 1.2
        })
        .to_string();
        let (st_bad_open, _, _) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&bad_open)).await;
        assert_eq!(st_bad_open, StatusCode::BAD_REQUEST);

        let good_open = serde_json::json!({
            "host_wall_id": 2001,
            "category": "Window",
            "offset_along_wall_m": 2.0,
            "sill_height_m": 0.9,
            "width_m": 1.5,
            "height_m": 1.2
        })
        .to_string();
        let (st_open_ok, _, b_open_ok) =
            http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&good_open)).await;
        assert_eq!(st_open_ok, StatusCode::CREATED, "create opening failed: {}", String::from_utf8_lossy(&b_open_ok));
        let open_created: serde_json::Value = serde_json::from_slice(&b_open_ok).unwrap();
        let open_id = open_created["element"]["id"].as_u64().unwrap() as u32;
        assert_eq!(open_created["host_wall_id"], 2001);
        assert_eq!(open_created["element"]["host_wall_id"], 2001);
        let open_x_before = open_created["element"]["bbox_min_m"][0].as_f64().unwrap();

        // Overlapping opening on same wall -> 409 Conflict
        let (st_open_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&good_open)).await;
        assert_eq!(st_open_dup, StatusCode::CONFLICT);

        // Translate host Wall 2001 by +1.0m in X -> hosted Window moves by +1.0m too, and 1-step Undo reverts both
        let wall_move = serde_json::json!({ "x_m": 1.0 }).to_string();
        let (st_mv, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2001", Some(&s.admin_tok), Some(&wall_move)).await;
        assert_eq!(st_mv, StatusCode::OK);
        let (_, _, b_sc3) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc3: serde_json::Value = serde_json::from_slice(&b_sc3).unwrap();
        let open_x_after =
            sc3["elements"].as_array().unwrap().iter().find(|e| e["id"] == open_id).unwrap()["bbox_min_m"][0].as_f64().unwrap();
        assert!((open_x_after - (open_x_before + 1.0)).abs() < 1e-3);

        let (st_undo2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_undo2, StatusCode::OK);
        let (_, _, b_sc4) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc4: serde_json::Value = serde_json::from_slice(&b_sc4).unwrap();
        let open_x_reverted =
            sc4["elements"].as_array().unwrap().iter().find(|e| e["id"] == open_id).unwrap()["bbox_min_m"][0].as_f64().unwrap();
        assert!((open_x_reverted - open_x_before).abs() < 1e-3);

        // 6. Wall rotation, out-of-bounds resize, and deletion with hosted opening -> 409 Conflict
        let wall_rot = serde_json::json!({ "yaw_deg": 15.0 }).to_string();
        let (st_wrot, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2001", Some(&s.admin_tok), Some(&wall_rot)).await;
        assert_eq!(st_wrot, StatusCode::CONFLICT);

        let wall_shrink = serde_json::json!({ "length_x_m": 2.5 }).to_string();
        let (st_wsh, _, _) = http_call(s.addr, Method::PATCH, "/api/studio/elements/2001", Some(&s.admin_tok), Some(&wall_shrink)).await;
        assert_eq!(st_wsh, StatusCode::CONFLICT);

        let (st_wdel, _, _) = http_call(s.addr, Method::DELETE, "/api/studio/elements/2001", Some(&s.admin_tok), None).await;
        assert_eq!(st_wdel, StatusCode::CONFLICT);

        // Rotated wall cannot host an opening yet -> 400 Bad Request
        let rot_wall = serde_json::json!({
            "category": "Wall",
            "x_m": 0.0,
            "y_m": 12.0,
            "z_m": 0.0,
            "length_x_m": 4.0,
            "width_y_m": 0.25,
            "height_z_m": 3.0,
            "yaw_deg": 30.0
        })
        .to_string();
        let (st_rw, _, b_rw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&rot_wall)).await;
        assert_eq!(st_rw, StatusCode::CREATED);
        let rw_id = serde_json::from_slice::<serde_json::Value>(&b_rw).unwrap()["id"].as_u64().unwrap();
        let bad_rot_open = serde_json::json!({
            "host_wall_id": rw_id,
            "category": "Door",
            "offset_along_wall_m": 0.5,
            "width_m": 0.9,
            "height_m": 2.1
        })
        .to_string();
        let (st_bro, _, b_bro) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&bad_rot_open)).await;
        assert_eq!(st_bro, StatusCode::CREATED);
        let bro_json: serde_json::Value = serde_json::from_slice(&b_bro).unwrap();
        assert!((bro_json["element"]["yaw_rad"].as_f64().unwrap() - 30.0_f64.to_radians()).abs() < 1e-4);

        // Hosted opening custom mark & host_wall_id preserved across Undo -> Redo
        let marked_open = serde_json::json!({
            "host_wall_id": 2001,
            "category": "Door",
            "offset_along_wall_m": 5.0,
            "width_m": 0.9,
            "height_m": 2.1,
            "mark": "D-CUSTOM-9"
        })
        .to_string();
        let (st_mo, _, b_mo) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&marked_open)).await;
        assert_eq!(st_mo, StatusCode::CREATED);
        let mo_id = serde_json::from_slice::<serde_json::Value>(&b_mo).unwrap()["element"]["id"].as_u64().unwrap();
        let (st_u_mo, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u_mo, StatusCode::OK);
        let (st_r_mo, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r_mo, StatusCode::OK);
        let (_, _, b_sc_mo) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc_mo: serde_json::Value = serde_json::from_slice(&b_sc_mo).unwrap();
        let mo_el = sc_mo["elements"].as_array().unwrap().iter().find(|e| e["id"] == mo_id).unwrap();
        assert_eq!(mo_el["mark"], "D-CUSTOM-9");
        assert_eq!(mo_el["host_wall_id"], 2001);

        // 7. MCP tools: revcraft_list_datums (Viewer+), revcraft_manage_level & revcraft_place_hosted_opening (Editor+, --read-only blocked)
        let (st_md, _, b_md) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 401,
                "method": "tools/call",
                "params": { "name": "revcraft_list_datums", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_md, StatusCode::OK);
        let md: serde_json::Value = serde_json::from_slice(&b_md).unwrap();
        assert_eq!(md["result"]["isError"], false);
        assert_eq!(md["result"]["structuredContent"]["levels"].as_array().unwrap().len(), 3);

        // revcraft_manage_level action='create' rejects update-only key level_id
        let (st_ml_bad, _, b_ml_bad) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4011,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_manage_level",
                    "arguments": { "action": "create", "name": "Bad", "elevation_m": 9.0, "level_id": 1001 }
                }
            }),
        )
        .await;
        assert_eq!(st_ml_bad, StatusCode::OK);
        let ml_bad: serde_json::Value = serde_json::from_slice(&b_ml_bad).unwrap();
        assert_eq!(ml_bad["result"]["isError"], true);
        assert_eq!(ml_bad["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");

        // revcraft_manage_level action='create' happy path + revcraft_place_hosted_opening happy path
        let (st_ml_ok, _, b_ml_ok) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4012,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_manage_level",
                    "arguments": { "action": "create", "name": "Penthouse", "elevation_m": 10.8 }
                }
            }),
        )
        .await;
        assert_eq!(st_ml_ok, StatusCode::OK);
        let ml_ok: serde_json::Value = serde_json::from_slice(&b_ml_ok).unwrap();
        assert_eq!(ml_ok["result"]["isError"], false);

        let (st_mo_mcp, _, b_mo_mcp) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4013,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_place_hosted_opening",
                    "arguments": {
                        "host_wall_id": 2001,
                        "category": "Window",
                        "offset_along_wall_m": 7.0,
                        "sill_height_m": 1.0,
                        "width_m": 1.0,
                        "height_m": 1.0,
                        "mark": "W-MCP-1"
                    }
                }
            }),
        )
        .await;
        assert_eq!(st_mo_mcp, StatusCode::OK);
        let mo_mcp: serde_json::Value = serde_json::from_slice(&b_mo_mcp).unwrap();
        assert_eq!(mo_mcp["result"]["isError"], false);
        assert_eq!(mo_mcp["result"]["structuredContent"]["element"]["mark"], "W-MCP-1");

        let ro_lvl = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 402,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_manage_level",
                    "arguments": { "action": "create", "name": "Roof", "elevation_m": 10.8 }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_lvl["result"]["isError"], true);
        assert_eq!(ro_lvl["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let ro_open = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 403,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_place_hosted_opening",
                    "arguments": {
                        "host_wall_id": 2001,
                        "category": "Window",
                        "offset_along_wall_m": 8.5,
                        "width_m": 0.5,
                        "height_m": 0.5
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_open["result"]["isError"], true);
        assert_eq!(ro_open["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
    }

    #[tokio::test]
    async fn studio_phase11_room_detection_auto_tagging_and_schedule_e2e() {
        let s = spawn_test_studio().await;

        // Add West (x=0) and East (x=10) perimeter walls to close the seeded 10m x 8m shell
        // (seeded Wall 2004 at x=6.6 splits it into 2 closed rooms: 6.6m x 8m and 3.4m x 8m;
        //  seeded partial Wall 2003 at x=4.1, y=0.2..4.5 is pruned as a degree-1 interior spur).
        for wall_x in [-0.1_f64, 9.9_f64] {
            let ext_wall = serde_json::json!({
                "category": "Wall",
                "x_m": wall_x,
                "y_m": 0.0,
                "z_m": 0.0,
                "length_x_m": 0.2,
                "width_y_m": 8.0,
                "height_z_m": 3.4
            })
            .to_string();
            let (st_pw, _, b_pw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&ext_wall)).await;
            assert_eq!(st_pw, StatusCode::CREATED, "perimeter wall failed: {}", String::from_utf8_lossy(&b_pw));
        }

        // 1. Dry-run room detection (Viewer+) -> 2 rooms detected, applied=false
        let dry_req = serde_json::json!({ "level_id": 1001, "apply": false }).to_string();
        let (st_dry, _, b_dry) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.viewer_tok), Some(&dry_req)).await;
        assert_eq!(st_dry, StatusCode::OK, "dry-run room detect failed: {}", String::from_utf8_lossy(&b_dry));
        let dry: serde_json::Value = serde_json::from_slice(&b_dry).unwrap();
        assert_eq!(dry["applied"], false);
        assert_eq!(dry["detected_rooms"].as_array().unwrap().len(), 2);
        assert!(dry["total_area_m2"].as_f64().unwrap() > 70.0);

        // 2. Viewer cannot apply rooms -> 403 Forbidden
        let apply_req = serde_json::json!({ "level_id": 1001, "apply": true, "auto_tag": true, "name_prefix": "Office" }).to_string();
        let (st_forb, _, _) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.viewer_tok), Some(&apply_req)).await;
        assert_eq!(st_forb, StatusCode::FORBIDDEN);

        // 3. Admin applies room detection + auto-tagging -> 201 Created, 2 rooms + 2 tags
        let (st_app, _, b_app) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.admin_tok), Some(&apply_req)).await;
        assert_eq!(st_app, StatusCode::CREATED, "apply room detect failed: {}", String::from_utf8_lossy(&b_app));
        let app: serde_json::Value = serde_json::from_slice(&b_app).unwrap();
        assert_eq!(app["applied"], true);
        assert_eq!(app["created_room_ids"].as_array().unwrap().len(), 2);
        assert_eq!(app["created_tag_ids"].as_array().unwrap().len(), 2);

        // Idempotent second call creates 0 duplicate rooms
        let (st_app2, _, b_app2) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.admin_tok), Some(&apply_req)).await;
        assert_eq!(st_app2, StatusCode::CREATED);
        let app2: serde_json::Value = serde_json::from_slice(&b_app2).unwrap();
        assert_eq!(app2["created_room_ids"].as_array().unwrap().len(), 0);

        // 4. GET /api/studio/schedules/rooms (Viewer+) -> 2 rooms with linked RoomTag labels
        let (st_sch, _, b_sch) = http_call(s.addr, Method::GET, "/api/studio/schedules/rooms", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sch, StatusCode::OK, "room schedule failed: {}", String::from_utf8_lossy(&b_sch));
        let sch: serde_json::Value = serde_json::from_slice(&b_sch).unwrap();
        assert_eq!(sch["total_rooms"], 2);
        assert!(sch["total_area_m2"].as_f64().unwrap() > 70.0);
        assert!(sch["total_volume_m3"].as_f64().unwrap() > 200.0);
        assert!(sch["rooms"].as_array().unwrap().iter().all(|r| r["tag_label"].as_str().is_some_and(|t| t.contains("Office"))));

        // 5. IFC4 export includes IFCSPACE linked via IFCRELAGGREGATES (WR31)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert!(ifc_text.contains("IFCSPACE("), "IFC4 export should emit IFCSPACE for detected rooms");
        assert!(ifc_text.contains("IFCRELAGGREGATES("), "IFC4 export should link IFCSPACE via IFCRELAGGREGATES (WR31)");

        // 6. 1-step Undo removes both rooms & tags; Redo restores both
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        let (_, _, b_sch_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/rooms", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_sch_u).unwrap()["total_rooms"], 0);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        let (_, _, b_sch_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/rooms", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_sch_r).unwrap()["total_rooms"], 2);

        // 7. MCP tools: revcraft_detect_rooms (dry-run Viewer+, apply blocked on --read-only) & revcraft_list_room_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 501,
                "method": "tools/call",
                "params": { "name": "revcraft_list_room_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["total_rooms"], 2);

        let ro_rm = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 502,
                "method": "tools/call",
                "params": { "name": "revcraft_detect_rooms", "arguments": { "apply": true } }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_rm["result"]["isError"], true);
        assert_eq!(ro_rm["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        // 8. Validation guards: out-of-range snap_tol_m, min_area_m2, empty name_prefix -> 400
        for bad_body in [
            serde_json::json!({ "snap_tol_m": 0.0 }).to_string(),
            serde_json::json!({ "min_area_m2": -1.0 }).to_string(),
            serde_json::json!({ "name_prefix": "   " }).to_string(),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.viewer_tok), Some(&bad_body)).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad_body}");
        }

        // 9. L-shaped concave room on a new Level (z=10m): 6m x 6m minus 3m x 3m corner = 27.0 m² (AABB = 36.0 m²)
        let lvl_req = serde_json::json!({ "name": "Level L-Shape", "elevation_m": 10.0 }).to_string();
        let (st_lvl, _, b_lvl) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.admin_tok), Some(&lvl_req)).await;
        assert_eq!(st_lvl, StatusCode::CREATED, "create level failed: {}", String::from_utf8_lossy(&b_lvl));
        let lvl_id = serde_json::from_slice::<serde_json::Value>(&b_lvl).unwrap()["level"]["id"].as_u64().unwrap() as u32;

        // 6 perimeter walls forming L-shape: (0,0)-(6,0)-(6,3)-(3,3)-(3,6)-(0,6)-(0,0) at z=10.0..13.0
        let l_walls: [(f64, f64, f64, f64); 6] = [
            (0.0, -0.1, 6.0, 0.2), // bottom: y=0, x=0..6
            (5.9, 0.0, 0.2, 3.0),  // right-low: x=6, y=0..3
            (3.0, 2.9, 3.0, 0.2),  // inner-horiz: y=3, x=3..6
            (2.9, 3.0, 0.2, 3.0),  // inner-vert: x=3, y=3..6
            (0.0, 5.9, 3.0, 0.2),  // top-left: y=6, x=0..3
            (-0.1, 0.0, 0.2, 6.0), // left: x=0, y=0..6
        ];
        for (x, y, lx, ly) in l_walls {
            let w_body = serde_json::json!({
                "category": "Wall",
                "level_id": lvl_id,
                "x_m": x,
                "y_m": y,
                "z_m": 10.0,
                "length_x_m": lx,
                "width_y_m": ly,
                "height_z_m": 3.0
            })
            .to_string();
            let (st_w, _, b_w) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&w_body)).await;
            assert_eq!(st_w, StatusCode::CREATED, "L-wall failed: {}", String::from_utf8_lossy(&b_w));
        }

        let l_apply = serde_json::json!({ "level_id": lvl_id, "apply": true, "auto_tag": true, "name_prefix": "Suite" }).to_string();
        let (st_la, _, b_la) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.admin_tok), Some(&l_apply)).await;
        assert_eq!(st_la, StatusCode::CREATED, "L-shape detect failed: {}", String::from_utf8_lossy(&b_la));
        let la: serde_json::Value = serde_json::from_slice(&b_la).unwrap();
        assert_eq!(la["detected_rooms"].as_array().unwrap().len(), 1);
        let l_room_id = la["created_room_ids"][0].as_u64().unwrap();

        // Schedule must report exact Shoelace polygon area (~27.0 m²), NOT AABB area (36.0 m²), and monotonic mark RM-103
        let (st_sch2, _, b_sch2) = http_call(s.addr, Method::GET, "/api/studio/schedules/rooms", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sch2, StatusCode::OK);
        let sch2: serde_json::Value = serde_json::from_slice(&b_sch2).unwrap();
        assert_eq!(sch2["total_rooms"], 3);
        let l_row = sch2["rooms"].as_array().unwrap().iter().find(|r| r["room_id"] == l_room_id).unwrap();
        let l_area = l_row["area_m2"].as_f64().unwrap();
        assert!((l_area - 27.0).abs() < 0.25, "expected L-shape Shoelace area ~27.0 m², got {l_area}");
        assert_eq!(l_row["mark"], "RM-103", "expected monotonic non-colliding mark RM-103");

        // 10. Workset lease conflict: another editor borrows Architecture -> apply returns 409 Conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/rooms/detect", Some(&s.admin_tok), Some(&l_apply)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase12_oriented_openings_and_wall_joins_e2e() {
        let s = spawn_test_studio().await;

        // 1. Oriented-wall hosted openings (45 deg rotated wall)
        let rot_wall = serde_json::json!({
            "category": "Wall",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 0.0,
            "length_x_m": 6.0,
            "width_y_m": 0.2,
            "height_z_m": 3.2,
            "yaw_deg": 45.0
        })
        .to_string();
        let (st_rw, _, b_rw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&rot_wall)).await;
        assert_eq!(st_rw, StatusCode::CREATED, "rot wall failed: {}", String::from_utf8_lossy(&b_rw));
        let rw_id = serde_json::from_slice::<serde_json::Value>(&b_rw).unwrap()["id"].as_u64().unwrap() as u32;

        // Place Door on 45-deg wall
        let door_req = serde_json::json!({
            "host_wall_id": rw_id,
            "category": "Door",
            "offset_along_wall_m": 1.0,
            "width_m": 1.0,
            "height_m": 2.1,
            "mark": "D-ROT-1"
        })
        .to_string();
        let (st_d, _, b_d) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&door_req)).await;
        assert_eq!(st_d, StatusCode::CREATED, "oriented door failed: {}", String::from_utf8_lossy(&b_d));
        let d_json: serde_json::Value = serde_json::from_slice(&b_d).unwrap();
        let door_id = d_json["element"]["id"].as_u64().unwrap();
        let door_yaw = d_json["element"]["yaw_rad"].as_f64().unwrap();
        assert!((door_yaw - 45.0_f64.to_radians()).abs() < 1e-4, "expected 45 deg yaw, got {door_yaw}");

        // Overlapping Window on rotated wall -> 409 Conflict
        let overlap_win = serde_json::json!({
            "host_wall_id": rw_id,
            "category": "Window",
            "offset_along_wall_m": 1.5,
            "sill_height_m": 0.8,
            "width_m": 1.2,
            "height_m": 1.2
        })
        .to_string();
        let (st_ov, _, _) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&overlap_win)).await;
        assert_eq!(st_ov, StatusCode::CONFLICT);

        // Non-overlapping Window on rotated wall -> 201 Created
        let ok_win = serde_json::json!({
            "host_wall_id": rw_id,
            "category": "Window",
            "offset_along_wall_m": 3.5,
            "sill_height_m": 0.9,
            "width_m": 1.5,
            "height_m": 1.2
        })
        .to_string();
        let (st_w, _, b_w) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&ok_win)).await;
        assert_eq!(st_w, StatusCode::CREATED, "oriented window failed: {}", String::from_utf8_lossy(&b_w));

        // Translate rotated wall by (+1.5, -0.5) -> hosted door translates identically (X & Y), yaw preserved
        let door_x0 = d_json["element"]["bbox_min_m"][0].as_f64().unwrap();
        let door_y0 = d_json["element"]["bbox_min_m"][1].as_f64().unwrap();
        let move_wall = serde_json::json!({ "x_m": 3.5, "y_m": 1.5 }).to_string();
        let (st_mv, _, b_mv) =
            http_call(s.addr, Method::PATCH, &format!("/api/studio/elements/{rw_id}"), Some(&s.admin_tok), Some(&move_wall)).await;
        assert_eq!(st_mv, StatusCode::OK, "move rot wall failed: {}", String::from_utf8_lossy(&b_mv));
        let (_, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        let door_after = sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == door_id).unwrap();
        let door_x1 = door_after["bbox_min_m"][0].as_f64().unwrap();
        let door_y1 = door_after["bbox_min_m"][1].as_f64().unwrap();
        assert!((door_x1 - (door_x0 + 1.5)).abs() < 1e-3, "door X did not translate with rotated wall");
        assert!((door_y1 - (door_y0 - 0.5)).abs() < 1e-3, "door Y did not translate with rotated wall");
        assert!((door_after["yaw_rad"].as_f64().unwrap() - 45.0_f64.to_radians()).abs() < 1e-4);

        // Shrinking rotated wall so hosted opening falls out of bounds -> 409 Conflict
        let shrink_wall = serde_json::json!({ "length_x_m": 2.0 }).to_string();
        let (st_sh, _, _) =
            http_call(s.addr, Method::PATCH, &format!("/api/studio/elements/{rw_id}"), Some(&s.admin_tok), Some(&shrink_wall)).await;
        assert_eq!(st_sh, StatusCode::CONFLICT);

        // 2. Wall L/T-Join Miter Geometry on a dedicated level (z=20m)
        let lvl_req = serde_json::json!({ "name": "Level Joins", "elevation_m": 20.0 }).to_string();
        let (st_lvl, _, b_lvl) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.admin_tok), Some(&lvl_req)).await;
        assert_eq!(st_lvl, StatusCode::CREATED);
        let lvl_id = serde_json::from_slice::<serde_json::Value>(&b_lvl).unwrap()["level"]["id"].as_u64().unwrap() as u32;

        // Wall A (South x=0..6, y=-0.1..0.1), Wall B (East x=5.9..6.1, y=0.15..5.0 -> L-join), Wall C (T-wall x=2.9..3.1, y=0.18..4.0 -> T-join)
        let mut join_wall_ids: Vec<u64> = Vec::new();
        for (x, y, lx, ly) in [(0.0, -0.1, 6.0, 0.2), (5.9, 0.15, 0.2, 4.85), (2.9, 0.18, 0.2, 3.82)] {
            let wb = serde_json::json!({
                "category": "Wall",
                "level_id": lvl_id,
                "x_m": x,
                "y_m": y,
                "z_m": 20.0,
                "length_x_m": lx,
                "width_y_m": ly,
                "height_z_m": 3.0
            })
            .to_string();
            let (st_cw, _, b_cw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&wb)).await;
            assert_eq!(st_cw, StatusCode::CREATED, "join wall failed: {}", String::from_utf8_lossy(&b_cw));
            join_wall_ids.push(serde_json::from_slice::<serde_json::Value>(&b_cw).unwrap()["id"].as_u64().unwrap());
        }
        let wall_b_id = join_wall_ids[1];
        let wall_c_id = join_wall_ids[2];

        // Snapshot Wall B bbox_min_m[1] before trim (0.15m)
        let (_, _, b_pre) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let pre_sc: serde_json::Value = serde_json::from_slice(&b_pre).unwrap();
        let wb_y0_before =
            pre_sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_b_id).unwrap()["bbox_min_m"][1].as_f64().unwrap();

        // Dry-run join analysis (Viewer+) -> 1 LJoin + 1 TJoin + 0 XJoin
        let dry_j = serde_json::json!({ "level_id": lvl_id, "join_tol_m": 0.30, "apply_trim": false }).to_string();
        let (st_dj, _, b_dj) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.viewer_tok), Some(&dry_j)).await;
        assert_eq!(st_dj, StatusCode::OK, "dry-run joins failed: {}", String::from_utf8_lossy(&b_dj));
        let dj: serde_json::Value = serde_json::from_slice(&b_dj).unwrap();
        assert_eq!(dj["l_join_count"], 1);
        assert_eq!(dj["t_join_count"], 1);
        assert_eq!(dj["x_join_count"], 0);
        assert_eq!(dj["applied_trim"], false);
        let l_join = dj["joins"].as_array().unwrap().iter().find(|j| j["kind"] == "LJoin").unwrap();
        assert!((l_join["miter_angle_deg"].as_f64().unwrap() - 90.0).abs() < 1.0);
        assert_eq!(l_join["join_polygon_m"].as_array().unwrap().len(), 4);

        // Viewer cannot apply_trim -> 403 Forbidden
        let app_j = serde_json::json!({ "level_id": lvl_id, "join_tol_m": 0.30, "apply_trim": true }).to_string();
        let (st_fj, _, _) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.viewer_tok), Some(&app_j)).await;
        assert_eq!(st_fj, StatusCode::FORBIDDEN);

        // Invalid join_tol_m -> 400 Bad Request
        let bad_j = serde_json::json!({ "level_id": lvl_id, "join_tol_m": 0.0 }).to_string();
        let (st_bj, _, _) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.viewer_tok), Some(&bad_j)).await;
        assert_eq!(st_bj, StatusCode::BAD_REQUEST);

        // Place a hosted Door on Wall C (T-wall) so apply_trim safely skips Wall C and records it in skipped_hosted_wall_ids
        let hosted_c = serde_json::json!({
            "host_wall_id": wall_c_id,
            "category": "Door",
            "offset_along_wall_m": 1.2,
            "width_m": 0.9,
            "height_m": 2.1
        })
        .to_string();
        let (st_hc, _, _) = http_call(s.addr, Method::POST, "/api/studio/openings", Some(&s.admin_tok), Some(&hosted_c)).await;
        assert_eq!(st_hc, StatusCode::CREATED);
        let (_, _, b_c_pre) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let wc_y0_before = serde_json::from_slice::<serde_json::Value>(&b_c_pre).unwrap()["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == wall_c_id)
            .unwrap()["bbox_min_m"][1]
            .as_f64()
            .unwrap();

        // Admin applies trim -> 200 OK, trims Wall B cleanly, skips hosted Wall C, Undo restores exact bbox, Redo reapplies
        let (st_aj, _, b_aj) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.admin_tok), Some(&app_j)).await;
        assert_eq!(st_aj, StatusCode::OK, "apply joins failed: {}", String::from_utf8_lossy(&b_aj));
        let aj: serde_json::Value = serde_json::from_slice(&b_aj).unwrap();
        assert_eq!(aj["applied_trim"], true);
        let trimmed_ids: Vec<u64> = aj["trimmed_wall_ids"].as_array().unwrap().iter().filter_map(|v| v.as_u64()).collect();
        let skipped_ids: Vec<u64> = aj["skipped_hosted_wall_ids"].as_array().unwrap().iter().filter_map(|v| v.as_u64()).collect();
        assert!(trimmed_ids.contains(&wall_b_id), "expected Wall B to be trimmed: {trimmed_ids:?}");
        assert!(skipped_ids.contains(&wall_c_id), "expected hosted Wall C in skipped_hosted_wall_ids: {skipped_ids:?}");
        assert!(!trimmed_ids.contains(&wall_c_id));

        let (_, _, b_post) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let post_sc: serde_json::Value = serde_json::from_slice(&b_post).unwrap();
        let wb_y0_trimmed =
            post_sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_b_id).unwrap()["bbox_min_m"][1].as_f64().unwrap();
        let wc_y0_after =
            post_sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_c_id).unwrap()["bbox_min_m"][1].as_f64().unwrap();
        assert!((wb_y0_trimmed - wb_y0_before).abs() > 0.05, "Wall B should have trimmed toward corner");
        assert!((wc_y0_after - wc_y0_before).abs() < 1e-4, "Hosted Wall C must remain unchanged");

        let (st_uj, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_uj, StatusCode::OK);
        let (_, _, b_undo) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let wb_y0_undo = serde_json::from_slice::<serde_json::Value>(&b_undo).unwrap()["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == wall_b_id)
            .unwrap()["bbox_min_m"][1]
            .as_f64()
            .unwrap();
        assert!((wb_y0_undo - wb_y0_before).abs() < 1e-4, "Undo must restore Wall B bbox exactly");

        let (st_rj, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_rj, StatusCode::OK);
        let (_, _, b_redo) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
        let wb_y0_redo = serde_json::from_slice::<serde_json::Value>(&b_redo).unwrap()["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == wall_b_id)
            .unwrap()["bbox_min_m"][1]
            .as_f64()
            .unwrap();
        assert!((wb_y0_redo - wb_y0_trimmed).abs() < 1e-4, "Redo must reapply Wall B trim exactly");

        // 2b. Non-90 deg angled L-join (45 deg) + X-join crossing on dedicated Level Angled (z=30m)
        let lvl2_req = serde_json::json!({ "name": "Level Angled", "elevation_m": 30.0 }).to_string();
        let (st_l2, _, b_l2) = http_call(s.addr, Method::POST, "/api/studio/levels", Some(&s.admin_tok), Some(&lvl2_req)).await;
        assert_eq!(st_l2, StatusCode::CREATED);
        let lvl2_id = serde_json::from_slice::<serde_json::Value>(&b_l2).unwrap()["level"]["id"].as_u64().unwrap() as u32;

        // Angled L-join: horizontal wall (0..4, y=0) + 45-deg wall starting at (4, 0) extending along (+cos45, +sin45)
        let ang_walls = [
            serde_json::json!({ "category": "Wall", "level_id": lvl2_id, "x_m": 0.0, "y_m": -0.1, "z_m": 30.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 }),
            serde_json::json!({ "category": "Wall", "level_id": lvl2_id, "x_m": 3.4142, "y_m": 1.3142, "z_m": 30.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0, "yaw_deg": 45.0 }),
            // X-join crossing pair centered at (20, 20)
            serde_json::json!({ "category": "Wall", "level_id": lvl2_id, "x_m": 18.0, "y_m": 19.9, "z_m": 30.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 }),
            serde_json::json!({ "category": "Wall", "level_id": lvl2_id, "x_m": 19.9, "y_m": 18.0, "z_m": 30.0, "length_x_m": 0.2, "width_y_m": 4.0, "height_z_m": 3.0 }),
        ];
        for aw in &ang_walls {
            let (st_aw, _, b_aw) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&aw.to_string())).await;
            assert_eq!(st_aw, StatusCode::CREATED, "angled/x wall failed: {}", String::from_utf8_lossy(&b_aw));
        }
        let dry_l2 = serde_json::json!({ "level_id": lvl2_id, "join_tol_m": 0.30, "apply_trim": false }).to_string();
        let (st_d2, _, b_d2) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.viewer_tok), Some(&dry_l2)).await;
        assert_eq!(st_d2, StatusCode::OK);
        let d2: serde_json::Value = serde_json::from_slice(&b_d2).unwrap();
        assert_eq!(d2["l_join_count"], 1, "expected 1 angled L-join: {d2}");
        assert_eq!(d2["x_join_count"], 1, "expected 1 X-join: {d2}");
        assert_eq!(d2["t_join_count"], 0);
        let ang_l = d2["joins"].as_array().unwrap().iter().find(|j| j["kind"] == "LJoin").unwrap();
        assert!((ang_l["miter_angle_deg"].as_f64().unwrap() - 45.0).abs() < 1.0);
        let poly = ang_l["join_polygon_m"].as_array().unwrap();
        assert_eq!(poly.len(), 4);
        let mut area2 = 0.0_f64;
        for i in 0..poly.len() {
            let p0 = poly[i].as_array().unwrap();
            let p1 = poly[(i + 1) % poly.len()].as_array().unwrap();
            area2 += p0[0].as_f64().unwrap() * p1[1].as_f64().unwrap() - p1[0].as_f64().unwrap() * p0[1].as_f64().unwrap();
        }
        assert!(0.5 * area2.abs() > 0.01, "angled miter polygon area must be non-degenerate, got {}", 0.5 * area2.abs());

        // 3. MCP tool #25: revcraft_analyze_wall_joins (dry-run Viewer+, Viewer apply_trim -> FORBIDDEN, --read-only -> READ_ONLY_BLOCKED)
        let (st_mj, _, b_mj) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 601,
                "method": "tools/call",
                "params": { "name": "revcraft_analyze_wall_joins", "arguments": { "level_id": lvl_id } }
            }),
        )
        .await;
        assert_eq!(st_mj, StatusCode::OK);
        let mj: serde_json::Value = serde_json::from_slice(&b_mj).unwrap();
        assert_eq!(mj["result"]["isError"], false);
        assert_eq!(mj["result"]["structuredContent"]["l_join_count"], 1);

        let (st_mvf, _, b_mvf) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 603,
                "method": "tools/call",
                "params": { "name": "revcraft_analyze_wall_joins", "arguments": { "level_id": lvl_id, "apply_trim": true } }
            }),
        )
        .await;
        assert_eq!(st_mvf, StatusCode::OK);
        let mvf: serde_json::Value = serde_json::from_slice(&b_mvf).unwrap();
        assert_eq!(mvf["result"]["isError"], true);
        assert_eq!(mvf["result"]["structuredContent"]["error"]["code"], "FORBIDDEN");

        let ro_j = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 602,
                "method": "tools/call",
                "params": { "name": "revcraft_analyze_wall_joins", "arguments": { "level_id": lvl_id, "apply_trim": true } }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_j["result"]["isError"], true);
        assert_eq!(ro_j["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        // Workset lease conflict -> 409 Conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_cj, _, _) = http_call(s.addr, Method::POST, "/api/studio/walls/joins", Some(&s.admin_tok), Some(&app_j)).await;
        assert_eq!(st_cj, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase13_curtain_wall_grid_schedule_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot create curtain wall -> 403 Forbidden
        let cw_req = serde_json::json!({
            "start_m": [0.0, 20.0],
            "end_m": [6.0, 20.0],
            "height_m": 3.6,
            "base_offset_m": 0.0,
            "bay_count": 3,
            "transom_count": 1,
            "mullion_width_m": 0.06,
            "mullion_depth_m": 0.15,
            "panel_thickness_m": 0.028,
            "name": "South Lobby Facade"
        })
        .to_string();
        let (st_vf, _, _) = http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.viewer_tok), Some(&cw_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid diagonal, zero-length, out-of-bounds, and unknown level_id
        for bad_req in [
            serde_json::json!({ "start_m": [0.0, 20.0], "end_m": [4.0, 24.0], "height_m": 3.6, "bay_count": 2, "transom_count": 1 }),
            serde_json::json!({ "start_m": [2.0, 20.0], "end_m": [2.0, 20.0], "height_m": 3.6, "bay_count": 2 }),
            serde_json::json!({ "start_m": [0.0, 20.0], "end_m": [6.0, 20.0], "height_m": 3.6, "bay_count": 0 }),
            serde_json::json!({ "start_m": [0.0, 20.0], "end_m": [6.0, 20.0], "height_m": 0.1, "bay_count": 2 }),
        ] {
            let (st_bad, _, _) =
                http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.admin_tok), Some(&bad_req.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad_req}");
        }
        let missing_lvl = serde_json::json!({
            "level_id": 999_999,
            "start_m": [0.0, 20.0],
            "end_m": [6.0, 20.0],
            "height_m": 3.6,
            "bay_count": 2
        })
        .to_string();
        let (st_404, _, _) = http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        // 3. Admin creates 3-bay x 1-transom X-axis curtain wall -> 201 Created
        // Expected parts: 4 vertical mullions + 3*(1+2)=9 horizontal transoms = 13 mullions; 3*(1+1)=6 glazed panels
        let (st_cw, _, b_cw) = http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.admin_tok), Some(&cw_req)).await;
        assert_eq!(st_cw, StatusCode::CREATED, "create curtain wall failed: {}", String::from_utf8_lossy(&b_cw));
        let cw: serde_json::Value = serde_json::from_slice(&b_cw).unwrap();
        assert_eq!(cw["curtain_wall"]["mark"], "CW-001");
        assert_eq!(cw["curtain_wall"]["name"], "South Lobby Facade");
        assert_eq!(cw["vertical_mullion_count"], 4);
        assert_eq!(cw["horizontal_transom_count"], 9);
        let cw1_mullion_ids = cw["mullion_ids"].as_array().unwrap();
        let cw1_panel_ids = cw["panel_ids"].as_array().unwrap();
        assert_eq!(cw1_mullion_ids.len(), 13);
        assert_eq!(cw1_panel_ids.len(), 6);
        // 4 verticals * 3.6m = 14.4m + 9 transoms * (2.0 - 0.06)m = 17.46m -> 31.86m total mullion length
        let cw1_mullion_len = cw["total_mullion_length_m"].as_f64().unwrap();
        assert!((cw1_mullion_len - 31.86).abs() < 0.05, "expected ~31.86m mullion length, got {cw1_mullion_len}");
        // 6 panels * (2.0 - 0.06)m * (1.8 - 0.06)m = 6 * 1.94 * 1.74 = 20.2536 m2
        let cw1_glazing_area = cw["total_glazing_area_m2"].as_f64().unwrap();
        assert!((cw1_glazing_area - 20.2536).abs() < 0.05, "expected ~20.2536 m2 glazing, got {cw1_glazing_area}");
        assert!((cw["gross_wall_area_m2"].as_f64().unwrap() - 21.6).abs() < 1e-3);

        // 4. Live curtain wall schedule takeoff (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/curtain-walls", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_curtain_walls"], 1);
        assert_eq!(sc["total_mullions"], 13);
        assert_eq!(sc["total_panels"], 6);
        assert!((sc["total_glazing_area_m2"].as_f64().unwrap() - 20.2536).abs() < 0.05);

        // 5. Native IFC4 export emits exact 13 IFCMEMBER(.MULLION.) and 6 IFCPLATE(.CURTAIN_PANEL.)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert_eq!(ifc_text.matches(",.MULLION.);").count(), 13, "expected 13 IFCMEMBER .MULLION. in IFC4 export");
        assert_eq!(ifc_text.matches(",.CURTAIN_PANEL.);").count(), 6, "expected 6 IFCPLATE .CURTAIN_PANEL. in IFC4 export");

        // 6. Native .rvt export succeeds with curtain wall mullions & panels
        let (st_rvt, _, b_rvt) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rvt, StatusCode::OK);
        assert!(b_rvt.len() > 2048);

        // 7. 1-step Undo removes all mullions, panels, IFC4 entities, and schedule row; Redo restores them identically
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/curtain-walls", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["total_curtain_walls"], 0);
        assert_eq!(sc_u["total_mullions"], 0);
        assert_eq!(sc_u["total_panels"], 0);
        let (_, _, b_ifc_u) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(String::from_utf8_lossy(&b_ifc_u).matches(",.MULLION.);").count(), 0);
        assert_eq!(String::from_utf8_lossy(&b_ifc_u).matches(",.CURTAIN_PANEL.);").count(), 0);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/curtain-walls", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["total_curtain_walls"], 1);
        assert_eq!(sc_r["total_mullions"], 13);
        assert_eq!(sc_r["total_panels"], 6);

        // 7b. Partial deletion reconciliation: delete 1 mullion & 1 panel and verify live schedule updates cleanly
        let del_mid = cw1_mullion_ids[0].as_u64().unwrap();
        let del_pid = cw1_panel_ids[0].as_u64().unwrap();
        let (st_dm, _, _) = http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_mid}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_dm, StatusCode::OK);
        let (st_dp, _, _) = http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_pid}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_dp, StatusCode::OK);
        let (_, _, b_sc_del) = http_call(s.addr, Method::GET, "/api/studio/schedules/curtain-walls", Some(&s.viewer_tok), None).await;
        let sc_del: serde_json::Value = serde_json::from_slice(&b_sc_del).unwrap();
        assert_eq!(sc_del["total_mullions"], 12);
        assert_eq!(sc_del["total_panels"], 5);
        assert!(sc_del["total_mullion_length_m"].as_f64().unwrap() < cw1_mullion_len - 3.0);
        assert!(sc_del["total_glazing_area_m2"].as_f64().unwrap() < cw1_glazing_area - 3.0);

        // 7c. Y-axis oriented curtain wall (4m x 3.6m, 2 bays, 1 transom -> 3 verticals + 6 transoms = 9 mullions, 4 panels)
        let y_req = serde_json::json!({
            "start_m": [15.0, 0.0],
            "end_m": [15.0, 4.0],
            "height_m": 3.6,
            "bay_count": 2,
            "transom_count": 1,
            "name": "East Atrium Curtain Wall"
        })
        .to_string();
        let (st_yw, _, b_yw) = http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.admin_tok), Some(&y_req)).await;
        assert_eq!(st_yw, StatusCode::CREATED, "Y-axis curtain wall failed: {}", String::from_utf8_lossy(&b_yw));
        let yw: serde_json::Value = serde_json::from_slice(&b_yw).unwrap();
        assert_eq!(yw["curtain_wall"]["mark"], "CW-002");
        assert_eq!(yw["vertical_mullion_count"], 3);
        assert_eq!(yw["horizontal_transom_count"], 6);
        assert_eq!(yw["panel_count"], 4);
        assert!((yw["gross_wall_area_m2"].as_f64().unwrap() - 14.4).abs() < 1e-3);
        // 4 panels * 1.94 * 1.74 = 13.5024 m2
        assert!((yw["total_glazing_area_m2"].as_f64().unwrap() - 13.5024).abs() < 0.05);

        // 8. MCP tools #26 & #27: revcraft_create_curtain_wall & revcraft_list_curtain_wall_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 701,
                "method": "tools/call",
                "params": { "name": "revcraft_list_curtain_wall_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["total_curtain_walls"], 2);

        let ro_cw = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 702,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_curtain_wall",
                    "arguments": { "start_m": [0.0, 26.0], "end_m": [4.0, 26.0], "height_m": 3.0, "bay_count": 2 }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_cw["result"]["isError"], true);
        assert_eq!(ro_cw["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let (st_mv, _, b_mv) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 703,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_curtain_wall",
                    "arguments": { "start_m": [0.0, 26.0], "end_m": [4.0, 26.0], "height_m": 3.0, "bay_count": 2 }
                }
            }),
        )
        .await;
        assert_eq!(st_mv, StatusCode::OK);
        let mv: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
        assert_eq!(mv["result"]["isError"], true);
        assert_eq!(mv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

        // Admin MCP create succeeds -> 3 curtain walls total (CW-003)
        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 704,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_curtain_wall",
                    "arguments": { "start_m": [0.0, 26.0], "end_m": [4.0, 26.0], "height_m": 3.0, "bay_count": 2, "transom_count": 1 }
                }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "admin MCP create curtain wall failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["curtain_wall"]["mark"], "CW-003");

        // 9. Workset lease conflict -> 409 Conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/curtain-walls", Some(&s.admin_tok), Some(&cw_req)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase14_multistory_stair_railing_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot create stair -> 403 Forbidden
        let stair_req = serde_json::json!({
            "origin_m": [20.0, 20.0],
            "direction": "PosX",
            "layout": "Switchback",
            "story_count": 2,
            "story_height_m": 3.5,
            "run_width_m": 1.20,
            "max_riser_m": 0.175,
            "tread_depth_m": 0.280,
            "landing_depth_m": 1.20,
            "include_railings": true,
            "railing_height_m": 1.07,
            "name": "Core Egress Stair A"
        })
        .to_string();
        let (st_vf, _, _) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.viewer_tok), Some(&stair_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid layout, direction, story_count, bounds -> 400; unknown level_id -> 404
        for bad_req in [
            serde_json::json!({ "origin_m": [20.0, 20.0], "layout": "Spiral", "story_count": 1 }),
            serde_json::json!({ "origin_m": [20.0, 20.0], "direction": "Diag", "story_count": 1 }),
            serde_json::json!({ "origin_m": [20.0, 20.0], "story_count": 0 }),
            serde_json::json!({ "origin_m": [20.0, 20.0], "story_count": 9 }),
            serde_json::json!({ "origin_m": [20.0, 20.0], "run_width_m": 0.2 }),
        ] {
            let (st_bad, _, _) =
                http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&bad_req.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad_req}");
        }
        let missing_lvl = serde_json::json!({ "base_level_id": 999_999, "origin_m": [20.0, 20.0] }).to_string();
        let (st_404, _, _) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        // 3. Admin creates 2-story Switchback stair with railings -> 201 Created
        // 2 stories * 2 runs = 4 runs; 2 mid-landings + 1 floor-transfer landing = 3 landings; 4 runs * 2 sides = 8 railings
        let (st_cr, _, b_cr) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&stair_req)).await;
        assert_eq!(st_cr, StatusCode::CREATED, "create stair failed: {}", String::from_utf8_lossy(&b_cr));
        let cr: serde_json::Value = serde_json::from_slice(&b_cr).unwrap();
        assert_eq!(cr["stair"]["mark"], "ST-001");
        assert_eq!(cr["stair"]["name"], "Core Egress Stair A");
        assert_eq!(cr["stair"]["layout"], "Switchback");
        assert_eq!(cr["stair"]["story_count"], 2);
        assert!((cr["stair"]["total_rise_m"].as_f64().unwrap() - 7.0).abs() < 1e-3);
        assert_eq!(cr["stair"]["total_risers"], 40);
        assert!((cr["stair"]["actual_riser_m"].as_f64().unwrap() - 0.175).abs() < 1e-4);
        assert_eq!(cr["stair"]["code_compliant"], true);
        assert!(cr["stair"]["code_warnings"].as_array().unwrap().is_empty());
        let run_ids = cr["run_ids"].as_array().unwrap();
        let landing_ids = cr["landing_ids"].as_array().unwrap();
        let railing_ids = cr["railing_ids"].as_array().unwrap();
        assert_eq!(run_ids.len(), 4);
        assert_eq!(landing_ids.len(), 3);
        assert_eq!(railing_ids.len(), 8);
        let init_rail_len = cr["stair"]["total_railing_length_m"].as_f64().unwrap();
        assert!(init_rail_len > 20.0, "expected >20m total railing length, got {init_rail_len}");

        // 4. Live stair schedule (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/stairs", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_stairs"], 1);
        assert_eq!(sc["total_runs"], 4);
        assert_eq!(sc["total_landings"], 3);
        assert_eq!(sc["total_railings"], 8);
        assert_eq!(sc["compliant_stairs"], 1);

        // 5. Native IFC4 export emits IFCSTAIR, 4x IFCSTAIRFLIGHT(.STRAIGHT.), 3x IFCSLAB(.LANDING.), 8x IFCRAILING(.GUARDRAIL.)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert!(ifc_text.contains("=IFCSTAIR("), "expected IFCSTAIR in IFC4 export");
        assert_eq!(ifc_text.matches("=IFCSTAIRFLIGHT(").count(), 4, "expected 4 IFCSTAIRFLIGHT in IFC4 export");
        assert_eq!(ifc_text.matches(",.LANDING.);").count(), 3, "expected 3 IFCSLAB(.LANDING.) in IFC4 export");
        assert!(ifc_text.matches("=IFCRAILING(").count() >= 8, "expected >= 8 IFCRAILING in IFC4 export");

        // 6. Native .rvt export succeeds
        let (st_rvt, _, b_rvt) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rvt, StatusCode::OK);
        assert!(b_rvt.len() > 2048);

        // 7. 1-step Undo removes all stair/run/landing/railing elements & schedule row; Redo restores them
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/stairs", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["total_stairs"], 0);
        assert_eq!(sc_u["total_runs"], 0);
        assert_eq!(sc_u["total_railings"], 0);
        let (_, _, b_ifc_u) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(String::from_utf8_lossy(&b_ifc_u).matches("=IFCSTAIRFLIGHT(").count(), 0);
        assert_eq!(String::from_utf8_lossy(&b_ifc_u).matches(",.LANDING.);").count(), 0);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/stairs", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["total_stairs"], 1);
        assert_eq!(sc_r["total_runs"], 4);
        assert_eq!(sc_r["total_landings"], 3);
        assert_eq!(sc_r["total_railings"], 8);

        // 7b. Partial deletion reconciliation: delete 1 railing -> total_railings drops from 8 to 7
        let del_rail = railing_ids[0].as_u64().unwrap();
        let (st_dr, _, _) = http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_rail}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_dr, StatusCode::OK);
        let (_, _, b_sc_d) = http_call(s.addr, Method::GET, "/api/studio/schedules/stairs", Some(&s.viewer_tok), None).await;
        let sc_d: serde_json::Value = serde_json::from_slice(&b_sc_d).unwrap();
        assert_eq!(sc_d["total_railings"], 7);
        assert!(sc_d["total_railing_length_m"].as_f64().unwrap() < init_rail_len - 1.0);

        // 7c. Straight PosY stair with steep non-compliant riser (0.21m > IBC 0.178m) & narrow tread (0.24m < 0.279m)
        let steep_req = serde_json::json!({
            "origin_m": [35.0, 10.0],
            "direction": "PosY",
            "layout": "Straight",
            "story_count": 1,
            "story_height_m": 2.94,
            "run_width_m": 0.90,
            "max_riser_m": 0.21,
            "tread_depth_m": 0.24,
            "include_railings": false,
            "name": "Mezzanine Service Stair"
        })
        .to_string();
        let (st_st, _, b_st) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&steep_req)).await;
        assert_eq!(st_st, StatusCode::CREATED, "straight stair failed: {}", String::from_utf8_lossy(&b_st));
        let st_val: serde_json::Value = serde_json::from_slice(&b_st).unwrap();
        assert_eq!(st_val["stair"]["mark"], "ST-002");
        assert_eq!(st_val["stair"]["code_compliant"], false);
        assert!(st_val["stair"]["code_warnings"].as_array().unwrap().len() >= 2);
        assert_eq!(st_val["run_ids"].as_array().unwrap().len(), 1);
        assert_eq!(st_val["landing_ids"].as_array().unwrap().len(), 0);
        assert_eq!(st_val["railing_ids"].as_array().unwrap().len(), 0);

        // 7d. Guardrail height < IBC §1015.3 (1.0668m / 42in) flags warning, top_level_id conflict -> 400,
        //     and origin_m near +/-MAX_COORD_M overflowing world bounds -> 400
        let conflict_req = serde_json::json!({
            "base_level_id": 1001,
            "top_level_id": 1002,
            "story_count": 2,
            "origin_m": [20.0, 20.0]
        })
        .to_string();
        let (st_top_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&conflict_req)).await;
        assert_eq!(st_top_conf, StatusCode::BAD_REQUEST);

        let overflow_req = serde_json::json!({
            "origin_m": [9999.5, 0.0],
            "direction": "PosX",
            "layout": "Straight",
            "story_count": 1
        })
        .to_string();
        let (st_ovf, _, _) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&overflow_req)).await;
        assert_eq!(st_ovf, StatusCode::BAD_REQUEST);

        // 8. MCP tools #28 & #29: revcraft_create_stair & revcraft_list_stair_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 801,
                "method": "tools/call",
                "params": { "name": "revcraft_list_stair_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["total_stairs"], 2);
        assert_eq!(ms["result"]["structuredContent"]["compliant_stairs"], 1);

        let ro_st = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 802,
                "method": "tools/call",
                "params": { "name": "revcraft_create_stair", "arguments": { "origin_m": [45.0, 20.0] } }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_st["result"]["isError"], true);
        assert_eq!(ro_st["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let (st_mv, _, b_mv) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 803,
                "method": "tools/call",
                "params": { "name": "revcraft_create_stair", "arguments": { "origin_m": [45.0, 20.0] } }
            }),
        )
        .await;
        assert_eq!(st_mv, StatusCode::OK);
        let mv: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
        assert_eq!(mv["result"]["isError"], true);
        assert_eq!(mv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 804,
                "method": "tools/call",
                "params": { "name": "revcraft_create_stair", "arguments": { "origin_m": [45.0, 20.0], "layout": "Straight", "story_count": 1 } }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "admin MCP create stair failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["stair"]["mark"], "ST-003");

        // 9. Workset lease conflict -> 409 Conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/stairs", Some(&s.admin_tok), Some(&stair_req)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase15_structural_framing_bay_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author structural framing bays -> 403 Forbidden
        let bay_req = serde_json::json!({
            "origin_m": [20.0, 20.0],
            "bays_x": 2,
            "bays_y": 2,
            "bay_spacing_x_m": 6.0,
            "bay_spacing_y_m": 6.0,
            "story_count": 2,
            "story_height_m": 3.6,
            "column_width_m": 0.45,
            "column_depth_m": 0.45,
            "beam_width_m": 0.30,
            "beam_depth_m": 0.55,
            "slab_thickness_m": 0.22,
            "include_slabs": true,
            "include_foundations": true,
            "name": "North Tower Frame"
        })
        .to_string();
        let (st_vf, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.viewer_tok), Some(&bay_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid payloads rejected with 400/422/404
        for bad in [
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 0, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 0, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 13, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 1.0, "bay_spacing_y_m": 6.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 25.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0, "story_count": 0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0, "story_count": 13}),
            serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 2.0, "bay_spacing_y_m": 6.0, "column_width_m": 2.0}),
            serde_json::json!({"origin_m": [9995.0, 0.0], "bays_x": 2, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0}),
        ] {
            let (st_bad, _, _) =
                http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&bad.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        }
        let unknown_key = serde_json::json!({"origin_m": [0.0, 0.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0, "unknown_key": 1}).to_string();
        let (st_422, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&unknown_key)).await;
        assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);
        let missing_lvl = serde_json::json!({
            "base_level_id": 99999,
            "origin_m": [20.0, 20.0],
            "bays_x": 1,
            "bays_y": 1,
            "bay_spacing_x_m": 6.0,
            "bay_spacing_y_m": 6.0
        })
        .to_string();
        let (st_404, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        // Baseline IFC4 entity counts & level refs before creating SF-001
        let base_lrefs = s.state.writer.read().unwrap().required_level_refs.len();
        let (_, _, b_ifc0) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc0 = String::from_utf8(b_ifc0).unwrap();
        let base_cols = ifc0.matches("=IFCCOLUMN(").count();
        let base_beams = ifc0.matches("=IFCBEAM(").count();
        let base_slabs = ifc0.matches("=IFCSLAB(").count();
        let base_fdns = ifc0.matches("=IFCFOOTING(").count();

        // 3. Create 2x2 bay, 2-story structural frame:
        //    nodes = 3*3 = 9 -> 18 columns (9*2), 24 beams ((2*3 + 3*2)*2), 2 slabs, 9 pad foundations
        let (st_cr, _, b_cr) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&bay_req)).await;
        assert_eq!(st_cr, StatusCode::CREATED, "framing bay failed: {}", String::from_utf8_lossy(&b_cr));
        let cr: serde_json::Value = serde_json::from_slice(&b_cr).unwrap();
        assert_eq!(cr["framing_bay"]["mark"], "SF-001");
        assert_eq!(cr["framing_bay"]["name"], "North Tower Frame");
        assert_eq!(cr["framing_bay"]["serviceability_ok"], true);
        let col_ids = cr["column_ids"].as_array().unwrap();
        let beam_ids = cr["beam_ids"].as_array().unwrap();
        let slab_ids = cr["slab_ids"].as_array().unwrap();
        let fdn_ids = cr["foundation_ids"].as_array().unwrap();
        assert_eq!(col_ids.len(), 18);
        assert_eq!(beam_ids.len(), 24);
        assert_eq!(slab_ids.len(), 2);
        assert_eq!(fdn_ids.len(), 9);
        // Exact non-overlapping concrete volume:
        //   18*(0.45*0.45*3.38) + 24*(5.55*0.30*0.55) + 2*(12.45*12.45*0.22) + 9*(1.8*1.8*0.55) = 118.5372 m3
        let orig_vol = cr["framing_bay"]["total_concrete_volume_m3"].as_f64().unwrap();
        assert!((orig_vol - 118.5372).abs() < 0.02, "expected exact non-overlapping volume ~118.5372 m3, got {orig_vol}");

        // 4. Live Structural Framing Schedule (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/structural-framing", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_framing_bays"], 1);
        assert_eq!(sc["total_columns"], 18);
        assert_eq!(sc["total_beams"], 24);
        assert_eq!(sc["total_slabs"], 2);
        assert_eq!(sc["total_foundations"], 9);

        // 5. Native IFC4 export includes exact deltas for IFCCOLUMN, IFCBEAM, IFCSLAB(.FLOOR.), and IFCFOOTING(.PAD_FOOTING.)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.contains("FILE_SCHEMA(('IFC4'))"));
        assert!(ifc_text.contains("IFCRELCONTAINEDINSPATIALSTRUCTURE("));
        assert!(ifc_text.contains(".PAD_FOOTING."));
        assert!(ifc_text.contains(".FLOOR."));
        assert_eq!(ifc_text.matches("=IFCCOLUMN(").count(), base_cols + 18);
        assert_eq!(ifc_text.matches("=IFCBEAM(").count(), base_beams + 24);
        assert_eq!(ifc_text.matches("=IFCSLAB(").count(), base_slabs + 2);
        assert_eq!(ifc_text.matches("=IFCFOOTING(").count(), base_fdns + 9);

        // 6. 1-step Undo removes all 53 elements, level refs, & catalog entry; Redo restores all cleanly
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/structural-framing", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["total_framing_bays"], 0);
        assert_eq!(sc_u["total_columns"], 0);
        let (_, _, b_ifc_u) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc_u = String::from_utf8(b_ifc_u).unwrap();
        assert_eq!(ifc_u.matches("=IFCCOLUMN(").count(), base_cols);
        assert_eq!(ifc_u.matches("=IFCBEAM(").count(), base_beams);
        assert_eq!(ifc_u.matches("=IFCFOOTING(").count(), base_fdns);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs + 51);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/structural-framing", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["total_framing_bays"], 1);
        assert_eq!(sc_r["total_columns"], 18);
        assert_eq!(sc_r["total_beams"], 24);
        assert_eq!(sc_r["total_slabs"], 2);
        assert_eq!(sc_r["total_foundations"], 9);
        assert!((sc_r["total_concrete_volume_m3"].as_f64().unwrap() - orig_vol).abs() < 0.001);

        // 7. Partial deletion reconciliation: delete 1 beam -> total_beams 24 -> 23 and volume drops by 5.55*0.30*0.55 = 0.91575 m3
        let del_beam = beam_ids[0].as_u64().unwrap();
        let (st_db, _, _) = http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_beam}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_db, StatusCode::OK);
        let (_, _, b_sc_d) = http_call(s.addr, Method::GET, "/api/studio/schedules/structural-framing", Some(&s.viewer_tok), None).await;
        let sc_d: serde_json::Value = serde_json::from_slice(&b_sc_d).unwrap();
        assert_eq!(sc_d["total_beams"], 23);
        let vol_after_del = sc_d["total_concrete_volume_m3"].as_f64().unwrap();
        assert!((orig_vol - vol_after_del - 0.91575).abs() < 0.01, "expected beam delta ~0.9158 m3, got {}", orig_vol - vol_after_del);

        // 8. Slender beam warning (12m span / 0.40m depth = 30.0 > 20.0) & slab-free frame
        let slender_req = serde_json::json!({
            "origin_m": [50.0, 20.0],
            "bays_x": 1,
            "bays_y": 1,
            "bay_spacing_x_m": 12.0,
            "bay_spacing_y_m": 6.0,
            "beam_depth_m": 0.40,
            "include_slabs": false,
            "include_foundations": false,
            "name": "Long-Span Canopy"
        })
        .to_string();
        let (st_sl, _, b_sl) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&slender_req)).await;
        assert_eq!(st_sl, StatusCode::CREATED);
        let sl: serde_json::Value = serde_json::from_slice(&b_sl).unwrap();
        assert_eq!(sl["framing_bay"]["mark"], "SF-002");
        assert_eq!(sl["framing_bay"]["serviceability_ok"], false);
        assert!(!sl["framing_bay"]["warnings"].as_array().unwrap().is_empty());
        assert_eq!(sl["slab_ids"].as_array().unwrap().len(), 0);
        assert_eq!(sl["foundation_ids"].as_array().unwrap().len(), 0);

        // 9. MCP tools #30 & #31: revcraft_create_framing_bay & revcraft_list_structural_framing_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 901,
                "method": "tools/call",
                "params": { "name": "revcraft_list_structural_framing_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["total_framing_bays"], 2);

        let ro_fb = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 902,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "origin_m": [80.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0 }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_fb["result"]["isError"], true);
        assert_eq!(ro_fb["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        // MCP Viewer RBAC rejection + story_count=0 + missing base_level_id
        let (_, _, b_mv) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 904,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "origin_m": [80.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0 }
                }
            }),
        )
        .await;
        let mv: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
        assert_eq!(mv["result"]["isError"], true);

        let (_, _, b_m0) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 905,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "origin_m": [80.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0, "story_count": 0 }
                }
            }),
        )
        .await;
        let m0: serde_json::Value = serde_json::from_slice(&b_m0).unwrap();
        assert_eq!(m0["result"]["isError"], true);

        let (_, _, b_m404) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 906,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "base_level_id": 99999, "origin_m": [80.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0 }
                }
            }),
        )
        .await;
        let m404: serde_json::Value = serde_json::from_slice(&b_m404).unwrap();
        assert_eq!(m404["result"]["isError"], true);

        // L/d == 20.0 boundary (10.0m / 0.50m = 20.0 -> serviceability_ok=true)
        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 903,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "origin_m": [80.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 10.0, "bay_spacing_y_m": 6.0, "beam_depth_m": 0.50 }
                }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "MCP create framing bay failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["framing_bay"]["mark"], "SF-003");
        assert_eq!(ma["result"]["structuredContent"]["framing_bay"]["serviceability_ok"], true);

        // 10. Workset lease conflict -> Structure lock blocks all bays (HTTP & MCP); Architecture lock blocks slabbed bays only
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_arch_conf, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&bay_req)).await;
        assert_eq!(st_arch_conf, StatusCode::CONFLICT);
        // Slab-free frame does not touch Architecture, so it still succeeds!
        let (st_noslab_ok, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&slender_req)).await;
        assert_eq!(st_noslab_ok, StatusCode::CREATED);

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", unix_now_s(), 300).unwrap();
        let (st_str_conf, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&slender_req)).await;
        assert_eq!(st_str_conf, StatusCode::CONFLICT);
        let (_, _, b_mconf) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 907,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_framing_bay",
                    "arguments": { "origin_m": [110.0, 20.0], "bays_x": 1, "bays_y": 1, "bay_spacing_x_m": 6.0, "bay_spacing_y_m": 6.0 }
                }
            }),
        )
        .await;
        let mconf: serde_json::Value = serde_json::from_slice(&b_mconf).unwrap();
        assert_eq!(mconf["result"]["isError"], true);
    }

    #[tokio::test]
    async fn studio_phase16_parametric_roof_authoring_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author roofs -> 403 Forbidden
        let gable_req = serde_json::json!({
            "origin_m": [0.0, 0.0],
            "width_x_m": 12.0,
            "depth_y_m": 8.0,
            "kind": "gable",
            "slope_deg": 30.0,
            "ridge_axis": "x",
            "eave_overhang_m": 0.6,
            "thickness_m": 0.28,
            "name": "Main Gable Roof"
        })
        .to_string();
        let (st_vf, _, _) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.viewer_tok), Some(&gable_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid payloads rejected with 400 / 422 / 404
        for bad in [
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 0.5, "depth_y_m": 8.0, "kind": "gable"}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 250.0, "kind": "gable"}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "flat", "slope_deg": 15.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "gable", "slope_deg": 2.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "hip", "slope_deg": 65.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "gable", "eave_overhang_m": 4.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "gable", "thickness_m": 0.05}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "gable", "base_offset_m": 60.0}),
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "gable", "name": "   "}),
            serde_json::json!({"origin_m": [9995.0, 0.0], "width_x_m": 12.0, "depth_y_m": 8.0, "kind": "flat"}),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&bad.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        }
        let unknown_key =
            serde_json::json!({"origin_m": [0.0, 0.0], "width_x_m": 10.0, "depth_y_m": 8.0, "kind": "flat", "extra": 1}).to_string();
        let (st_422, _, _) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&unknown_key)).await;
        assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);

        let missing_lvl =
            serde_json::json!({"level_id": 99999, "origin_m": [0.0, 0.0], "width_x_m": 10.0, "depth_y_m": 8.0, "kind": "flat"}).to_string();
        let (st_404, _, _) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        // Baseline IFC4 roof count & writer refs
        let base_lrefs = s.state.writer.read().unwrap().required_level_refs.len();
        let (_, _, b_ifc0) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc0 = String::from_utf8(b_ifc0).unwrap();
        let base_roofs = ifc0.matches("=IFCROOF(").count();

        // 3. Create Gable Roof (eff_x = 13.2, eff_y = 9.2, slope = 30 deg):
        //    plan_area = 121.44 m2, sloped_area = 121.44 / cos(30 deg) = 140.2268 m2, ridge_height = 4.6 * tan(30 deg) = 2.6558 m
        let (st_g, _, b_g) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&gable_req)).await;
        assert_eq!(st_g, StatusCode::CREATED, "gable roof failed: {}", String::from_utf8_lossy(&b_g));
        let g: serde_json::Value = serde_json::from_slice(&b_g).unwrap();
        assert_eq!(g["roof"]["mark"], "RF-001");
        assert_eq!(g["roof"]["kind"], "gable");
        assert_eq!(g["roof"]["ifc_predefined_type"], "GABLE_ROOF");
        assert_eq!(g["roof"]["drainage_ok"], true);
        let g_plan = g["roof"]["plan_area_m2"].as_f64().unwrap();
        let g_sloped = g["roof"]["sloped_surface_area_m2"].as_f64().unwrap();
        let g_ridge_h = g["roof"]["ridge_height_m"].as_f64().unwrap();
        assert!((g_plan - 121.44).abs() < 0.01, "expected plan_area 121.44, got {g_plan}");
        assert!((g_sloped - (121.44 / 30.0_f64.to_radians().cos())).abs() < 0.02, "unexpected sloped area {g_sloped}");
        assert!((g_ridge_h - (4.6 * 30.0_f64.to_radians().tan())).abs() < 0.01, "unexpected ridge height {g_ridge_h}");
        assert!((g["roof"]["ridge_length_m"].as_f64().unwrap() - 13.2).abs() < 0.01);

        // 4. Create Hip Roof (14x10m + 0.5m overhang -> 15x11m -> ridge_length = 4.0m)
        let hip_req = serde_json::json!({
            "origin_m": [25.0, 0.0],
            "width_x_m": 14.0,
            "depth_y_m": 10.0,
            "kind": "hip",
            "slope_deg": 25.0,
            "eave_overhang_m": 0.5,
            "name": "South Wing Hip"
        })
        .to_string();
        let (st_h, _, b_h) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&hip_req)).await;
        assert_eq!(st_h, StatusCode::CREATED, "hip roof failed: {}", String::from_utf8_lossy(&b_h));
        let h: serde_json::Value = serde_json::from_slice(&b_h).unwrap();
        assert_eq!(h["roof"]["mark"], "RF-002");
        assert_eq!(h["roof"]["ifc_predefined_type"], "HIP_ROOF");
        assert_eq!(h["roof"]["geometry_representation"], "hip_envelope_proxy");
        assert!((h["roof"]["ridge_length_m"].as_f64().unwrap() - 4.0).abs() < 0.01);

        // 5. Create Flat Roof with sub-minimum drainage slope (1.19 deg < exact 1/4:12 = 1.1935 deg -> drainage_ok = false + warning)
        let flat_req = serde_json::json!({
            "origin_m": [50.0, 0.0],
            "width_x_m": 10.0,
            "depth_y_m": 10.0,
            "kind": "flat",
            "slope_deg": 1.19,
            "eave_overhang_m": 0.0,
            "name": "Mechanical Flat Roof"
        })
        .to_string();
        let (st_f, _, b_f) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&flat_req)).await;
        assert_eq!(st_f, StatusCode::CREATED, "flat roof failed: {}", String::from_utf8_lossy(&b_f));
        let f: serde_json::Value = serde_json::from_slice(&b_f).unwrap();
        assert_eq!(f["roof"]["mark"], "RF-003");
        assert_eq!(f["roof"]["ifc_predefined_type"], "FLAT_ROOF");
        assert_eq!(f["roof"]["drainage_ok"], false);
        assert!(!f["roof"]["warnings"].as_array().unwrap().is_empty());

        // 6. Native IFC4 export includes exact +3 IFCROOF entities with .GABLE_ROOF., .HIP_ROOF., and .FLAT_ROOF.
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.contains("FILE_SCHEMA(('IFC4'))"));
        assert_eq!(ifc_text.matches("=IFCROOF(").count(), base_roofs + 3);
        assert!(ifc_text.contains(".GABLE_ROOF."));
        assert!(ifc_text.contains(".HIP_ROOF."));
        assert!(ifc_text.contains(".FLAT_ROOF."));

        // 7. Live Roof Schedule (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/roofs", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_roofs"], 3);
        assert_eq!(sc["active_roofs"], 3);
        assert_eq!(sc["drainage_compliant_count"], 2);

        // 8. Undo removes RF-003 cleanly (elements, level refs, IFC4 count, live schedule); Redo restores RF-003
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs + 2);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/roofs", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["active_roofs"], 2);
        let (_, _, b_ifc_u) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc_u = String::from_utf8(b_ifc_u).unwrap();
        assert_eq!(ifc_u.matches("=IFCROOF(").count(), base_roofs + 2);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs + 3);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/roofs", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["active_roofs"], 3);

        // 9. Deletion reconciliation: delete RF-003 element -> active_roofs drops 3 -> 2
        let del_id = f["roof_element_id"].as_u64().unwrap();
        let (st_d, _, _) = http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_id}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_d, StatusCode::OK);
        let (_, _, b_sc_d) = http_call(s.addr, Method::GET, "/api/studio/schedules/roofs", Some(&s.viewer_tok), None).await;
        let sc_d: serde_json::Value = serde_json::from_slice(&b_sc_d).unwrap();
        assert_eq!(sc_d["active_roofs"], 2);

        // 10. MCP tools #32 & #33: revcraft_create_roof & revcraft_list_roof_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 921,
                "method": "tools/call",
                "params": { "name": "revcraft_list_roof_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["active_roofs"], 2);

        let ro_r = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 922,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_roof",
                    "arguments": { "origin_m": [75.0, 0.0], "width_x_m": 8.0, "depth_y_m": 6.0, "kind": "gable" }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_r["result"]["isError"], true);
        assert_eq!(ro_r["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let (_, _, b_mv) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 923,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_roof",
                    "arguments": { "origin_m": [75.0, 0.0], "width_x_m": 8.0, "depth_y_m": 6.0, "kind": "gable" }
                }
            }),
        )
        .await;
        let mv: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
        assert_eq!(mv["result"]["isError"], true);

        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 924,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_roof",
                    "arguments": { "origin_m": [75.0, 0.0], "width_x_m": 8.0, "depth_y_m": 12.0, "kind": "gable", "ridge_axis": "y", "slope_deg": 25.0, "eave_overhang_m": 0.5 }
                }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "MCP create roof failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["roof"]["mark"], "RF-004");
        assert_eq!(ma["result"]["structuredContent"]["roof"]["ridge_axis"], "y");
        assert_eq!(ma["result"]["structuredContent"]["roof"]["geometry_representation"], "extruded_profile");
        assert!((ma["result"]["structuredContent"]["roof"]["ridge_length_m"].as_f64().unwrap() - 13.0).abs() < 0.01);
        assert_eq!(ma["result"]["structuredContent"]["roof"]["drainage_ok"], true);

        // 11. Workset lease conflict -> Architecture lock blocks roof authoring (HTTP 409 & MCP error)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/roofs", Some(&s.admin_tok), Some(&gable_req)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
        let (_, _, b_mconf) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 925,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_roof",
                    "arguments": { "origin_m": [95.0, 0.0], "width_x_m": 8.0, "depth_y_m": 6.0, "kind": "gable" }
                }
            }),
        )
        .await;
        let mconf: serde_json::Value = serde_json::from_slice(&b_mconf).unwrap();
        assert_eq!(mconf["result"]["isError"], true);
    }

    #[tokio::test]
    async fn studio_phase17_parametric_mep_run_authoring_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author MEP runs -> 403 Forbidden
        let duct_req = serde_json::json!({
            "kind": "duct_rect",
            "system_name": "Supply Air",
            "waypoints_m": [[0.0, 0.0, 3.0], [10.0, 0.0, 3.0], [10.0, 6.0, 3.0]],
            "width_m": 0.50,
            "height_m": 0.30,
            "flow_rate_l_s": 600.0,
            "name": "Main Supply Trunk"
        })
        .to_string();
        let (st_vf, _, _) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.viewer_tok), Some(&duct_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid payloads -> 400 / 422 / 404
        for bad in [
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[0.0, 0.0, 3.0]]}),
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[0.0, 0.0, 3.0], [0.01, 0.0, 3.0]]}),
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[0.0, 0.0, 3.0], [10.0, 0.0, 3.0]], "width_m": 0.01}),
            serde_json::json!({"kind": "pipe", "waypoints_m": [[0.0, 0.0, 2.5], [8.0, 0.0, 2.5]], "diameter_m": 3.0}),
            serde_json::json!({"kind": "pipe", "waypoints_m": [[0.0, 0.0, 2.5], [8.0, 0.0, 2.5]], "width_m": 0.20}),
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[0.0, 0.0, 3.0], [10.0, 0.0, 3.0]], "diameter_m": 0.30}),
            serde_json::json!({"kind": "pipe", "waypoints_m": [[0.0, 0.0, 2.5], [8.0, 0.0, 2.5]], "flow_rate_l_s": -1.0}),
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[0.0, 0.0, 3.0], [10.0, 0.0, 3.0]], "name": "   "}),
            serde_json::json!({"kind": "duct_rect", "waypoints_m": [[10005.0, 0.0, 3.0], [10010.0, 0.0, 3.0]]}),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&bad.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        }
        let unknown_key = serde_json::json!({"kind": "pipe", "waypoints_m": [[0.0, 0.0, 2.5], [5.0, 0.0, 2.5]], "extra": 1}).to_string();
        let (st_422, _, _) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&unknown_key)).await;
        assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);

        let missing_lvl =
            serde_json::json!({"level_id": 99999, "kind": "pipe", "waypoints_m": [[0.0, 0.0, 2.5], [5.0, 0.0, 2.5]]}).to_string();
        let (st_404, _, _) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        // Baseline IFC4 MEP counts & writer refs
        let base_lrefs = s.state.writer.read().unwrap().required_level_refs.len();
        let (_, _, b_ifc0) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc0 = String::from_utf8(b_ifc0).unwrap();
        let base_ducts = ifc0.matches("=IFCDUCTSEGMENT(").count();
        let base_pipes = ifc0.matches("=IFCPIPESEGMENT(").count();
        let base_trays = ifc0.matches("=IFCCABLECARRIERSEGMENT(").count();

        // 3. Create 2-segment Rectangular Supply Duct (L = 16.0 m, 0.50 x 0.30 m, Q = 600 L/s -> V = 4.0 m/s <= 7.5 m/s, AR = 1.67 <= 4.0 -> sizing_ok = true)
        let (st_d, _, b_d) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&duct_req)).await;
        assert_eq!(st_d, StatusCode::CREATED, "duct run failed: {}", String::from_utf8_lossy(&b_d));
        let d: serde_json::Value = serde_json::from_slice(&b_d).unwrap();
        assert_eq!(d["run"]["mark"], "MEP-001");
        assert_eq!(d["run"]["kind"], "duct_rect");
        assert_eq!(d["run"]["ifc_entity"], "IFCDUCTSEGMENT");
        assert_eq!(d["run"]["segment_count"], 2);
        assert_eq!(d["run"]["elbow_count"], 1);
        assert!((d["run"]["total_length_m"].as_f64().unwrap() - 16.0).abs() < 0.01);
        assert!((d["run"]["velocity_m_s"].as_f64().unwrap() - 4.0).abs() < 0.01);
        assert!(d["run"]["pressure_drop_pa"].as_f64().unwrap() > 0.0);
        assert_eq!(d["run"]["sizing_ok"], true);
        // Sheet-metal surface area = 2*(0.50 + 0.30)*16.0 = 25.6 m2
        assert!((d["run"]["surface_area_m2"].as_f64().unwrap() - 25.6).abs() < 0.02);

        // 4. Create 2-segment Pressurized Pipe with high velocity (D = 0.05 m, Q = 10 L/s -> V = 5.093 m/s > 2.5 m/s -> sizing_ok = false + warning)
        let pipe_req = serde_json::json!({
            "kind": "pipe",
            "system_name": "Domestic Cold Water",
            "waypoints_m": [[0.0, 2.0, 2.6], [8.0, 2.0, 2.6], [8.0, 6.0, 2.6]],
            "diameter_m": 0.05,
            "flow_rate_l_s": 10.0,
            "name": "Undersized CW Riser"
        })
        .to_string();
        let (st_p, _, b_p) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&pipe_req)).await;
        assert_eq!(st_p, StatusCode::CREATED, "pipe run failed: {}", String::from_utf8_lossy(&b_p));
        let p: serde_json::Value = serde_json::from_slice(&b_p).unwrap();
        assert_eq!(p["run"]["mark"], "MEP-002");
        assert_eq!(p["run"]["ifc_entity"], "IFCPIPESEGMENT");
        assert_eq!(p["run"]["segment_count"], 2);
        assert!((p["run"]["total_length_m"].as_f64().unwrap() - 12.0).abs() < 0.01);
        assert!(p["run"]["velocity_m_s"].as_f64().unwrap() > 5.0);
        assert!(p["run"]["head_loss_m"].as_f64().unwrap() > 0.0);
        assert_eq!(p["run"]["sizing_ok"], false);
        assert!(!p["run"]["warnings"].as_array().unwrap().is_empty());

        // 5. Create 1-segment Cable Tray (L = 10.0 m, 0.30 x 0.10 m)
        let tray_req = serde_json::json!({
            "kind": "cable_tray",
            "system_name": "Power Distribution",
            "waypoints_m": [[0.0, 4.0, 2.8], [10.0, 4.0, 2.8]],
            "width_m": 0.30,
            "height_m": 0.10,
            "name": "Main Power Tray"
        })
        .to_string();
        let (st_t, _, b_t) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&tray_req)).await;
        assert_eq!(st_t, StatusCode::CREATED, "cable tray failed: {}", String::from_utf8_lossy(&b_t));
        let t: serde_json::Value = serde_json::from_slice(&b_t).unwrap();
        assert_eq!(t["run"]["mark"], "MEP-003");
        assert_eq!(t["run"]["ifc_entity"], "IFCCABLECARRIERSEGMENT");
        assert_eq!(t["run"]["sizing_ok"], true);

        // 6. Native IFC4 export includes +2 IFCDUCTSEGMENT, +2 IFCPIPESEGMENT, +1 IFCCABLECARRIERSEGMENT
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.contains("FILE_SCHEMA(('IFC4'))"));
        assert_eq!(ifc_text.matches("=IFCDUCTSEGMENT(").count(), base_ducts + 2);
        assert_eq!(ifc_text.matches("=IFCPIPESEGMENT(").count(), base_pipes + 2);
        assert_eq!(ifc_text.matches("=IFCCABLECARRIERSEGMENT(").count(), base_trays + 1);

        // 7. Live MEP Schedule (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/mep", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_runs"], 3);
        assert_eq!(sc["active_runs"], 3);
        assert_eq!(sc["active_segments"], 5);
        assert_eq!(sc["sizing_compliant_count"], 2);
        assert!((sc["total_duct_length_m"].as_f64().unwrap() - 16.0).abs() < 0.01);
        assert!((sc["total_pipe_length_m"].as_f64().unwrap() - 12.0).abs() < 0.01);
        assert!((sc["total_cable_tray_length_m"].as_f64().unwrap() - 10.0).abs() < 0.01);

        // 8. Undo removes MEP-003 cleanly (elements, level refs, IFC4 count, live schedule); Redo restores MEP-003
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs + 4);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/mep", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["active_runs"], 2);
        assert_eq!(sc_u["active_segments"], 4);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().required_level_refs.len(), base_lrefs + 5);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/mep", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["active_runs"], 3);
        assert_eq!(sc_r["active_segments"], 5);

        // 9. Partial & full segment deletion reconciliation:
        //    (a) Delete seg 0 of MEP-001 (10 m segment) -> active_segments drops 5 -> 4, duct length drops 16 -> 6 m,
        //        elbow_count drops 1 -> 0, surface_area_m2 drops 25.6 -> 9.6 m2, pressure_drop_pa drops cleanly,
        //        and IFC4 IFCDUCTSEGMENT count drops +2 -> +1.
        let orig_dp = d["run"]["pressure_drop_pa"].as_f64().unwrap();
        let del_seg_id = d["segment_ids"][0].as_u64().unwrap();
        let (st_del, _, _) =
            http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_seg_id}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_del, StatusCode::OK);
        let (_, _, b_sc_d) = http_call(s.addr, Method::GET, "/api/studio/schedules/mep", Some(&s.viewer_tok), None).await;
        let sc_d: serde_json::Value = serde_json::from_slice(&b_sc_d).unwrap();
        assert_eq!(sc_d["active_segments"], 4);
        assert!((sc_d["total_duct_length_m"].as_f64().unwrap() - 6.0).abs() < 0.01);
        let row1_part = sc_d["runs"].as_array().unwrap().iter().find(|r| r["mark"] == "MEP-001").unwrap();
        assert_eq!(row1_part["active"], true);
        assert_eq!(row1_part["elbow_count"], 0);
        assert!((row1_part["surface_area_m2"].as_f64().unwrap() - 9.6).abs() < 0.02);
        let part_dp = row1_part["pressure_drop_pa"].as_f64().unwrap();
        assert!(part_dp > 0.0 && part_dp < orig_dp, "partial pressure_drop_pa {part_dp} should be in (0, {orig_dp})");
        let (_, _, b_ifc_d) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc_d = String::from_utf8(b_ifc_d).unwrap();
        assert_eq!(ifc_d.matches("=IFCDUCTSEGMENT(").count(), base_ducts + 1);

        //    (b) Delete seg 1 of MEP-001 (full run deletion) -> active_runs 3 -> 2, sizing_compliant_count 2 -> 1,
        //        MEP-001 active == false, length == 0, velocity == 0, pressure_drop == 0.
        let del_seg_id_2 = d["segment_ids"][1].as_u64().unwrap();
        let (st_del2, _, _) =
            http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_seg_id_2}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_del2, StatusCode::OK);
        let (_, _, b_sc_d2) = http_call(s.addr, Method::GET, "/api/studio/schedules/mep", Some(&s.viewer_tok), None).await;
        let sc_d2: serde_json::Value = serde_json::from_slice(&b_sc_d2).unwrap();
        assert_eq!(sc_d2["active_runs"], 2);
        assert_eq!(sc_d2["active_segments"], 3);
        assert_eq!(sc_d2["sizing_compliant_count"], 1);
        let row1_gone = sc_d2["runs"].as_array().unwrap().iter().find(|r| r["mark"] == "MEP-001").unwrap();
        assert_eq!(row1_gone["active"], false);
        assert_eq!(row1_gone["total_length_m"].as_f64().unwrap(), 0.0);
        assert_eq!(row1_gone["velocity_m_s"].as_f64().unwrap(), 0.0);
        assert_eq!(row1_gone["pressure_drop_pa"].as_f64().unwrap(), 0.0);

        //    (c) 64-char system_name with omitted name succeeds and truncates default name to <= 64 chars
        let long_sys = "S".repeat(64);
        let long_req = serde_json::json!({
            "kind": "pipe",
            "system_name": long_sys,
            "waypoints_m": [[0.0, 7.0, 2.5], [5.0, 7.0, 2.5]],
            "diameter_m": 0.10,
            "flow_rate_l_s": 5.0
        })
        .to_string();
        let (st_long, _, b_long) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&long_req)).await;
        assert_eq!(st_long, StatusCode::CREATED, "64-char system_name failed: {}", String::from_utf8_lossy(&b_long));
        let long_json: serde_json::Value = serde_json::from_slice(&b_long).unwrap();
        assert!(long_json["run"]["name"].as_str().unwrap().chars().count() <= 64);
        assert_eq!(long_json["run"]["sizing_ok"], true);

        // 10. MCP tools #34 & #35: revcraft_create_mep_run & revcraft_list_mep_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 931,
                "method": "tools/call",
                "params": { "name": "revcraft_list_mep_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["active_segments"], 4);

        let ro_m = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 932,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_mep_run",
                    "arguments": { "kind": "duct_round", "waypoints_m": [[0.0, 5.0, 3.0], [6.0, 5.0, 3.0]], "diameter_m": 0.30, "flow_rate_l_s": 250.0 }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_m["result"]["isError"], true);
        assert_eq!(ro_m["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let (_, _, b_mv) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 933,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_mep_run",
                    "arguments": { "kind": "duct_round", "waypoints_m": [[0.0, 5.0, 3.0], [6.0, 5.0, 3.0]], "diameter_m": 0.30 }
                }
            }),
        )
        .await;
        let mv: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
        assert_eq!(mv["result"]["isError"], true);

        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 934,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_mep_run",
                    "arguments": { "kind": "duct_round", "system_name": "Exhaust Air", "waypoints_m": [[0.0, 5.0, 3.0], [6.0, 5.0, 3.0]], "diameter_m": 0.30, "flow_rate_l_s": 250.0 }
                }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "MCP create MEP run failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["run"]["mark"], "MEP-005");
        assert_eq!(ma["result"]["structuredContent"]["run"]["kind"], "duct_round");
        assert_eq!(ma["result"]["structuredContent"]["run"]["sizing_ok"], true);
        let (_, _, b_ifc_r) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc_r = String::from_utf8(b_ifc_r).unwrap();
        assert_eq!(ifc_r.matches("=IFCDUCTSEGMENT(").count(), base_ducts + 1);

        // 11. Workset lease conflict -> MEP lock blocks MEP run authoring (HTTP 409 & MCP error)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", unix_now_s(), 300).unwrap();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/mep/runs", Some(&s.admin_tok), Some(&duct_req)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
        let (_, _, b_mconf) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 935,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_mep_run",
                    "arguments": { "kind": "pipe", "waypoints_m": [[0.0, 6.0, 2.5], [4.0, 6.0, 2.5]], "diameter_m": 0.08 }
                }
            }),
        )
        .await;
        let mconf: serde_json::Value = serde_json::from_slice(&b_mconf).unwrap();
        assert_eq!(mconf["result"]["isError"], true);
    }

    #[tokio::test]
    async fn studio_phase18_sheet_viewports_and_titleblock_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author sheets -> 403 Forbidden
        let sheet_req = serde_json::json!({
            "sheet_number": "A-101",
            "sheet_name": "Level 1 Floor Plan & Building Section",
            "paper_size": "arch_d",
            "discipline": "architectural",
            "revision": "Rev 1",
            "viewports": [
                { "view_name": "Level 1 Floor Plan", "kind": "floor_plan", "scale": 100 },
                { "view_name": "Longitudinal Section A-A", "kind": "section", "scale": 50 },
                { "view_name": "South Elevation", "kind": "elevation", "scale": 100 },
                { "view_name": "3D Isometric Overview", "kind": "three_d", "scale": 100 }
            ]
        })
        .to_string();
        let (st_vf, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.viewer_tok), Some(&sheet_req)).await;
        assert_eq!(st_vf, StatusCode::FORBIDDEN);

        // 2. Invalid payloads -> 400 / 422 / 404 / 409
        for bad in [
            serde_json::json!({"sheet_number": "   ", "sheet_name": "Blank Num", "viewports": [{"view_name": "V1", "kind": "section"}]}),
            serde_json::json!({"sheet_number": "A-001", "sheet_name": "No Viewports", "viewports": []}),
            serde_json::json!({"sheet_number": "A-002", "sheet_name": "Zero Scale", "viewports": [{"view_name": "V1", "kind": "section", "scale": 0}]}),
            serde_json::json!({"sheet_number": "A-003", "sheet_name": "Preset + Custom Width", "paper_size": "arch_d", "width_mm": 800.0, "viewports": [{"view_name": "V1", "kind": "section"}]}),
            serde_json::json!({"sheet_number": "A-004", "sheet_name": "Custom Missing Dims", "paper_size": "custom", "viewports": [{"view_name": "V1", "kind": "section"}]}),
            serde_json::json!({"sheet_number": "A-005", "sheet_name": "Out of Drawable Area", "paper_size": "iso_a3", "viewports": [{"view_name": "V1", "kind": "section", "box_mm": [20.0, 20.0, 390.0, 200.0]}]}),
            serde_json::json!({"sheet_number": "A-006", "sheet_name": "Dup Detail", "viewports": [{"view_name": "V1", "kind": "section", "detail_number": "1"}, {"view_name": "V2", "kind": "elevation", "detail_number": "1"}]}),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&bad.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        }

        let unknown_key = serde_json::json!({
            "sheet_number": "A-007",
            "sheet_name": "Extra Key",
            "viewports": [{"view_name": "V1", "kind": "section"}],
            "extra": 1
        })
        .to_string();
        let (st_422, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&unknown_key)).await;
        assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);

        let missing_lvl = serde_json::json!({
            "sheet_number": "A-008",
            "sheet_name": "Missing Level",
            "viewports": [{"view_name": "Plan", "kind": "floor_plan", "level_id": 99999}]
        })
        .to_string();
        let (st_404, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&missing_lvl)).await;
        assert_eq!(st_404, StatusCode::NOT_FOUND);

        let overlap_vps = serde_json::json!({
            "sheet_number": "A-009",
            "sheet_name": "Overlapping Viewports",
            "paper_size": "iso_a1",
            "viewports": [
                {"view_name": "V1", "kind": "section", "box_mm": [20.0, 20.0, 200.0, 150.0]},
                {"view_name": "V2", "kind": "elevation", "box_mm": [150.0, 100.0, 200.0, 150.0]}
            ]
        })
        .to_string();
        let (st_ov, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&overlap_vps)).await;
        assert_eq!(st_ov, StatusCode::CONFLICT);

        // Baseline writer counts
        let base_views = s.state.writer.read().unwrap().views.len();
        let base_sheets = s.state.writer.read().unwrap().sheets.len();
        let base_syms = s.state.writer.read().unwrap().symbol_names.len();

        // 3. Create 4-viewport auto-tiled ARCH D sheet A-101
        let (st_c1, _, b_c1) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&sheet_req)).await;
        assert_eq!(st_c1, StatusCode::CREATED, "sheet create failed: {}", String::from_utf8_lossy(&b_c1));
        let c1: serde_json::Value = serde_json::from_slice(&b_c1).unwrap();
        assert_eq!(c1["sheet"]["sheet_number"], "A-101");
        assert_eq!(c1["sheet"]["paper_size"], "arch_d");
        assert_eq!(c1["sheet"]["viewport_count"], 4);
        assert_eq!(c1["sheet"]["active_viewports"], 4);
        assert_eq!(c1["sheet"]["active"], true);
        assert!((c1["sheet"]["width_mm"].as_f64().unwrap() - 914.4).abs() < 0.05);
        assert!((c1["sheet"]["height_mm"].as_f64().unwrap() - 609.6).abs() < 0.05);
        assert!(c1["sheet"]["sheet_coverage_pct"].as_f64().unwrap() > 40.0);
        let sh1_id = c1["sheet"]["id"].as_u64().unwrap();
        assert_eq!(s.state.writer.read().unwrap().views.len(), base_views + 4);
        assert_eq!(s.state.writer.read().unwrap().sheets.len(), base_sheets + 1);
        assert_eq!(s.state.writer.read().unwrap().symbol_names.len(), base_syms + 5);

        // Duplicate sheet_number -> 409 Conflict
        let (st_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&sheet_req)).await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        // 4. Render live ISO 128 multi-viewport SVG 1.1 for A-101 (Viewer+)
        let (st_svg, _, b_svg) =
            http_call(s.addr, Method::GET, &format!("/api/studio/sheets/{sh1_id}/svg"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_svg, StatusCode::OK);
        let svg_text = String::from_utf8(b_svg).unwrap();
        assert!(svg_text.starts_with("<svg ") && svg_text.contains("</svg>"));
        assert!(svg_text.contains("A-101"));
        assert!(svg_text.contains("Level 1 Floor Plan"));
        assert!(svg_text.contains("Longitudinal Section A-A"));
        assert!(svg_text.contains("Rev 1"));
        // Missing sheet SVG -> 404
        let (st_svg404, _, _) = http_call(s.addr, Method::GET, "/api/studio/sheets/99999/svg", Some(&s.viewer_tok), None).await;
        assert_eq!(st_svg404, StatusCode::NOT_FOUND);

        // 5. Create custom-sized 1-viewport Structural sheet S-101 with XML-special chars in name
        let s101_req = serde_json::json!({
            "sheet_number": "S-101",
            "sheet_name": "Framing & Foundation <Plan>",
            "paper_size": "custom",
            "width_mm": 600.0,
            "height_mm": 420.0,
            "discipline": "structural",
            "revision": "Rev 0",
            "viewports": [
                { "view_name": "Foundation Plan", "kind": "floor_plan", "scale": 50, "box_mm": [20.0, 20.0, 440.0, 360.0] }
            ]
        })
        .to_string();
        let (st_c2, _, b_c2) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&s101_req)).await;
        assert_eq!(st_c2, StatusCode::CREATED, "S-101 failed: {}", String::from_utf8_lossy(&b_c2));
        let c2: serde_json::Value = serde_json::from_slice(&b_c2).unwrap();
        let sh2_id = c2["sheet"]["id"].as_u64().unwrap();
        let (st_svg2, _, b_svg2) =
            http_call(s.addr, Method::GET, &format!("/api/studio/sheets/{sh2_id}/svg"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_svg2, StatusCode::OK);
        let svg2 = String::from_utf8(b_svg2).unwrap();
        assert!(svg2.contains("Framing &amp; Foundation &lt;Plan&gt;"));

        // 6. Live Drawing Register / Sheet Schedule (Viewer+)
        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/sheets", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK);
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["total_sheets"], 2);
        assert_eq!(sc["active_sheets"], 2);
        assert_eq!(sc["active_viewports"], 5);

        // 7. Undo removes S-101 cleanly (views, sheets, symbol_names, schedule); Redo restores S-101
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().views.len(), base_views + 4);
        assert_eq!(s.state.writer.read().unwrap().sheets.len(), base_sheets + 1);
        assert_eq!(s.state.writer.read().unwrap().symbol_names.len(), base_syms + 5);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/sheets", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["active_sheets"], 1);
        assert_eq!(sc_u["active_viewports"], 4);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().views.len(), base_views + 5);
        assert_eq!(s.state.writer.read().unwrap().sheets.len(), base_sheets + 2);
        assert_eq!(s.state.writer.read().unwrap().symbol_names.len(), base_syms + 7);

        // 8. Non-3D viewport isolation + live schedule reconciliation:
        //    DELETE /api/studio/elements/{vp_id} rejects non-3D Viewport with 404, and removing
        //    1 viewport element reconciles active_viewports 5 -> 4 in the Drawing Register.
        let del_vp_id = c1["viewport_ids"][0].as_u64().unwrap() as u32;
        let (st_del, _, _) =
            http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{del_vp_id}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_del, StatusCode::NOT_FOUND);
        s.state.writer.write().unwrap().elements.retain(|e| e.id != del_vp_id);
        let (_, _, b_sc_d) = http_call(s.addr, Method::GET, "/api/studio/schedules/sheets", Some(&s.viewer_tok), None).await;
        let sc_d: serde_json::Value = serde_json::from_slice(&b_sc_d).unwrap();
        assert_eq!(sc_d["active_sheets"], 2);
        assert_eq!(sc_d["active_viewports"], 4);

        // 9. MCP tools #36 & #37: revcraft_create_sheet & revcraft_list_sheet_schedule
        let (st_ms, _, b_ms) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 941,
                "method": "tools/call",
                "params": { "name": "revcraft_list_sheet_schedule", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_ms, StatusCode::OK);
        let ms: serde_json::Value = serde_json::from_slice(&b_ms).unwrap();
        assert_eq!(ms["result"]["isError"], false);
        assert_eq!(ms["result"]["structuredContent"]["active_viewports"], 4);

        let ro_m = handle_mcp_jsonrpc(
            &s.state,
            "studio-admin",
            Role::Admin,
            true,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 942,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_sheet",
                    "arguments": {
                        "sheet_number": "M-101",
                        "sheet_name": "HVAC Plan",
                        "discipline": "mechanical",
                        "viewports": [{"view_name": "HVAC L1", "kind": "floor_plan", "scale": 100}]
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(ro_m["result"]["isError"], true);
        assert_eq!(ro_m["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");

        let (st_ma, _, b_ma) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 943,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_sheet",
                    "arguments": {
                        "sheet_number": "M-101",
                        "sheet_name": "HVAC Mechanical Plan",
                        "paper_size": "iso_a1",
                        "discipline": "mechanical",
                        "viewports": [{"view_name": "HVAC Level 1", "kind": "floor_plan", "scale": 100}]
                    }
                }
            }),
        )
        .await;
        assert_eq!(st_ma, StatusCode::OK);
        let ma: serde_json::Value = serde_json::from_slice(&b_ma).unwrap();
        assert_eq!(ma["result"]["isError"], false, "MCP create sheet failed: {ma}");
        assert_eq!(ma["result"]["structuredContent"]["sheet"]["sheet_number"], "M-101");

        // 10. Workset lease conflict: MEP lock blocks mechanical sheet authoring (409 & MCP error)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", unix_now_s(), 300).unwrap();
        let mep_sh = serde_json::json!({
            "sheet_number": "M-102",
            "sheet_name": "Blocked Sheet",
            "discipline": "mechanical",
            "viewports": [{"view_name": "HVAC L2", "kind": "section"}]
        })
        .to_string();
        let (st_conf, _, _) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&mep_sh)).await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
        let (_, _, b_mconf) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 944,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_sheet",
                    "arguments": {
                        "sheet_number": "M-102",
                        "sheet_name": "Blocked Sheet",
                        "discipline": "mechanical",
                        "viewports": [{"view_name": "HVAC L2", "kind": "section"}]
                    }
                }
            }),
        )
        .await;
        let mconf: serde_json::Value = serde_json::from_slice(&b_mconf).unwrap();
        assert_eq!(mconf["result"]["isError"], true);

        // 11. Fractional custom sheet auto-tiling edge clamp (500.01x400.01 mm) + 2D Drafting canvas
        let frac_sh = serde_json::json!({
            "sheet_number": "D-101",
            "sheet_name": "Typical Wall Details",
            "paper_size": "custom",
            "width_mm": 500.01,
            "height_mm": 400.01,
            "discipline": "architectural",
            "viewports": [
                {"view_name": "Detail 1", "kind": "drafting", "scale": 10},
                {"view_name": "Detail 2", "kind": "drafting", "scale": 10},
                {"view_name": "Detail 3", "kind": "drafting", "scale": 10},
                {"view_name": "Detail 4", "kind": "drafting", "scale": 10}
            ]
        })
        .to_string();
        let (st_f, _, b_f) = http_call(s.addr, Method::POST, "/api/studio/sheets", Some(&s.admin_tok), Some(&frac_sh)).await;
        assert_eq!(st_f, StatusCode::CREATED, "fractional custom sheet failed: {}", String::from_utf8_lossy(&b_f));
        let cf: serde_json::Value = serde_json::from_slice(&b_f).unwrap();
        let max_x = 500.01 - 15.0 - 110.0;
        let max_y = 400.01 - 15.0;
        for vp in cf["sheet"]["viewports"].as_array().unwrap() {
            let b = vp["box_mm"].as_array().unwrap();
            let x1 = b[0].as_f64().unwrap() + b[2].as_f64().unwrap();
            let y1 = b[1].as_f64().unwrap() + b[3].as_f64().unwrap();
            assert!(x1 <= max_x + 1e-6, "auto-tiled viewport right edge {x1} exceeded {max_x}");
            assert!(y1 <= max_y + 1e-6, "auto-tiled viewport bottom edge {y1} exceeded {max_y}");
        }
        let d_id = cf["sheet"]["id"].as_u64().unwrap();
        let (st_dsvg, _, b_dsvg) =
            http_call(s.addr, Method::GET, &format!("/api/studio/sheets/{d_id}/svg"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_dsvg, StatusCode::OK);
        let dsvg = String::from_utf8(b_dsvg).unwrap();
        assert!(dsvg.contains("2D DRAFTING CANVAS"));
    }

    #[tokio::test]
    async fn studio_phase19_parametric_rebar_cage_bbs_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author rebar cages (403), can read schedule (200)
        let bad_viewer = serde_json::json!({
            "host_element_id": 1001,
            "mark": "RC-V1"
        })
        .to_string();
        let (st_v, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.viewer_tok), Some(&bad_viewer)).await;
        assert_eq!(st_v, StatusCode::FORBIDDEN);
        let (st_s0, _, b_s0) = http_call(s.addr, Method::GET, "/api/studio/schedules/rebar", Some(&s.viewer_tok), None).await;
        assert_eq!(st_s0, StatusCode::OK);
        let s0: serde_json::Value = serde_json::from_slice(&b_s0).unwrap();
        assert_eq!(s0["active_cages"], 0);

        // 2. Create concrete Structural Beam (6.0m x 0.30m x 0.60m) + Structural Column (0.45m x 0.45m x 3.20m) + unsupported Furniture
        let beam_req = serde_json::json!({
            "category": "Beam",
            "x_m": 0.0,
            "y_m": 0.0,
            "z_m": 3.0,
            "length_x_m": 6.0,
            "width_y_m": 0.30,
            "height_z_m": 0.60
        })
        .to_string();
        let (st_b, _, b_b) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&beam_req)).await;
        assert_eq!(st_b, StatusCode::CREATED, "beam create failed: {}", String::from_utf8_lossy(&b_b));
        let beam_id = serde_json::from_slice::<serde_json::Value>(&b_b).unwrap()["id"].as_u64().unwrap() as u32;

        let col_req = serde_json::json!({
            "category": "StructuralColumn",
            "x_m": 8.0,
            "y_m": 0.0,
            "z_m": 0.0,
            "length_x_m": 0.45,
            "width_y_m": 0.45,
            "height_z_m": 3.20
        })
        .to_string();
        let (st_c, _, b_c) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&col_req)).await;
        assert_eq!(st_c, StatusCode::CREATED, "column create failed: {}", String::from_utf8_lossy(&b_c));
        let col_id = serde_json::from_slice::<serde_json::Value>(&b_c).unwrap()["id"].as_u64().unwrap() as u32;

        let furn_req = serde_json::json!({
            "category": "Roof",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 0.0,
            "length_x_m": 1.0,
            "width_y_m": 1.0,
            "height_z_m": 1.0
        })
        .to_string();
        let (st_f, _, b_f) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&furn_req)).await;
        assert_eq!(st_f, StatusCode::CREATED);
        let furn_id = serde_json::from_slice::<serde_json::Value>(&b_f).unwrap()["id"].as_u64().unwrap() as u32;

        // 3. Rejections: unknown host (404), unsupported host category (400), excessive cover (400), unknown field (422)
        let missing_host = serde_json::json!({"host_element_id": 999999, "mark": "RC-M1"}).to_string();
        let (st_nh, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&missing_host)).await;
        assert_eq!(st_nh, StatusCode::NOT_FOUND);

        let bad_cat = serde_json::json!({"host_element_id": furn_id, "mark": "RC-F1"}).to_string();
        let (st_bc, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&bad_cat)).await;
        assert_eq!(st_bc, StatusCode::BAD_REQUEST);

        let huge_cover = serde_json::json!({
            "host_element_id": beam_id,
            "mark": "RC-OV",
            "cover_mm": 140.0,
            "main_bar_diameter_mm": 25.0,
            "stirrup_diameter_mm": 12.0
        })
        .to_string();
        let (st_hc, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&huge_cover)).await;
        assert_eq!(st_hc, StatusCode::BAD_REQUEST);

        let extra_field = serde_json::json!({"host_element_id": beam_id, "mark": "RC-X", "bogus": 1}).to_string();
        let (st_ef, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&extra_field)).await;
        assert_eq!(st_ef, StatusCode::UNPROCESSABLE_ENTITY);

        // Physical bar overlap inside 300mm beam (32 bars of 40mm -> 16 per face) rejected (400)
        let overlap_bars = serde_json::json!({
            "host_element_id": beam_id,
            "mark": "RC-CLASH",
            "main_bar_diameter_mm": 40.0,
            "main_bar_count": 32,
            "stirrup_diameter_mm": 10.0,
            "cover_mm": 35.0
        })
        .to_string();
        let (st_ov, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&overlap_bars)).await;
        assert_eq!(st_ov, StatusCode::BAD_REQUEST);

        // Control character in mark & out-of-range bar diameter rejected (400)
        let ctrl_mark = serde_json::json!({"host_element_id": beam_id, "mark": "RC\nBAD"}).to_string();
        let (st_cm, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&ctrl_mark)).await;
        assert_eq!(st_cm, StatusCode::BAD_REQUEST);

        let bad_diam = serde_json::json!({"host_element_id": beam_id, "mark": "RC-D50", "main_bar_diameter_mm": 50.0}).to_string();
        let (st_bd, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&bad_diam)).await;
        assert_eq!(st_bd, StatusCode::BAD_REQUEST);

        // 4. Author parametric rebar cage inside concrete beam (BS 8666 shapes 00 + 51, ACI 318 / EC2 ratio)
        let cage_req = serde_json::json!({
            "host_element_id": beam_id,
            "mark": "RC-B1",
            "grade": "B500B",
            "main_bar_diameter_mm": 20.0,
            "main_bar_count": 6,
            "stirrup_diameter_mm": 10.0,
            "stirrup_spacing_mm": 150.0,
            "cover_mm": 35.0,
            "seismic_hooks": true
        })
        .to_string();
        let (st_ok, _, b_ok) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&cage_req)).await;
        assert_eq!(st_ok, StatusCode::CREATED, "rebar cage create failed: {}", String::from_utf8_lossy(&b_ok));
        let created: serde_json::Value = serde_json::from_slice(&b_ok).unwrap();
        assert_eq!(created["cage"]["mark"], "RC-B1");
        assert_eq!(created["cage"]["host_element_id"], beam_id);
        assert_eq!(created["cage"]["host_category"], "Beam");
        assert_eq!(created["cage"]["main_bar_count"], 6);
        assert!(created["cage"]["stirrup_count"].as_u64().unwrap() >= 35);
        assert!(created["cage"]["total_steel_mass_kg"].as_f64().unwrap() > 100.0);
        assert_eq!(created["cage"]["compliance_ok"], true);
        let rho = created["cage"]["reinforcement_ratio_pct"].as_f64().unwrap();
        assert!(rho > 0.5 && rho < 3.0, "expected realistic reinforcement ratio %, got {rho}");
        assert_eq!(created["cage"]["items"].as_array().unwrap().len(), 3);
        assert_eq!(created["cage"]["items"][0]["bs8666_shape_code"], "00");
        assert_eq!(created["cage"]["items"][0]["bar_mark"], "RC-B1-M1");
        assert_eq!(created["cage"]["items"][1]["bs8666_shape_code"], "00");
        assert_eq!(created["cage"]["items"][1]["bar_mark"], "RC-B1-M2");
        assert_eq!(created["cage"]["items"][2]["bs8666_shape_code"], "51");
        assert_eq!(created["cage"]["items"][2]["bar_mark"], "RC-B1-S1");

        // Duplicate active mark rejected (409)
        let (st_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&cage_req)).await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        // 5. Live BS 8666 / ACI 318 Bar Bending Schedule
        let (st_sch, _, b_sch) = http_call(s.addr, Method::GET, "/api/studio/schedules/rebar", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sch, StatusCode::OK);
        let sch: serde_json::Value = serde_json::from_slice(&b_sch).unwrap();
        assert_eq!(sch["active_cages"], 1);
        assert_eq!(sch["schedule_rows"].as_array().unwrap().len(), 3);
        assert!(sch["total_steel_mass_kg"].as_f64().unwrap() > 100.0);
        assert!(sch["total_steel_tonnes"].as_f64().unwrap() > 0.1);

        // 6. Deleting hosted beam is blocked with 409 while rebar is hosted
        let (st_del_blk, _, _) =
            http_call(s.addr, Method::DELETE, &format!("/api/studio/elements/{beam_id}"), Some(&s.admin_tok), None).await;
        assert_eq!(st_del_blk, StatusCode::CONFLICT);

        // 7. Native IFC4 IFCREINFORCINGBAR + .rvt binary export
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.matches("IFCREINFORCINGBAR(").count() >= 3, "expected >=3 IFCREINFORCINGBAR entities");

        let (st_rvt, _, b_rvt) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rvt, StatusCode::OK);
        assert!(b_rvt.len() > 2048);

        // 8. 1-step Undo removes cage & rebars; Redo restores them
        let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u, StatusCode::OK);
        let (_, _, b_sch_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/rebar", Some(&s.viewer_tok), None).await;
        let sch_u: serde_json::Value = serde_json::from_slice(&b_sch_u).unwrap();
        assert_eq!(sch_u["active_cages"], 0);
        assert_eq!(sch_u["schedule_rows"].as_array().unwrap().len(), 0);

        let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r, StatusCode::OK);
        let (_, _, b_sch_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/rebar", Some(&s.viewer_tok), None).await;
        let sch_r: serde_json::Value = serde_json::from_slice(&b_sch_r).unwrap();
        assert_eq!(sch_r["active_cages"], 1);
        assert_eq!(sch_r["schedule_rows"].as_array().unwrap().len(), 3);

        // 9. MCP tools #38 & #39: revcraft_create_rebar_cage & revcraft_list_rebar_schedule
        let (_, _, b_mlist) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 950,
                "method": "tools/call",
                "params": { "name": "revcraft_list_rebar_schedule", "arguments": {} }
            }),
        )
        .await;
        let mlist: serde_json::Value = serde_json::from_slice(&b_mlist).unwrap();
        assert_eq!(mlist["result"]["isError"], false);
        assert_eq!(mlist["result"]["structuredContent"]["active_cages"], 1);

        // Viewer denied on revcraft_create_rebar_cage
        let (_, _, b_mview) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 951,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_rebar_cage",
                    "arguments": { "host_element_id": col_id, "mark": "RC-C1" }
                }
            }),
        )
        .await;
        let mview: serde_json::Value = serde_json::from_slice(&b_mview).unwrap();
        assert_eq!(mview["result"]["isError"], true);

        // Admin creates vertical column rebar cage via MCP
        let (_, _, b_mcol) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 952,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_rebar_cage",
                    "arguments": {
                        "host_element_id": col_id,
                        "mark": "RC-C1",
                        "grade": "ASTM A615 Gr 60",
                        "main_bar_diameter_mm": 22.0,
                        "main_bar_count": 8,
                        "stirrup_diameter_mm": 10.0,
                        "stirrup_spacing_mm": 150.0,
                        "cover_mm": 40.0
                    }
                }
            }),
        )
        .await;
        let mcol: serde_json::Value = serde_json::from_slice(&b_mcol).unwrap();
        assert_eq!(mcol["result"]["isError"], false, "MCP column rebar failed: {mcol}");
        assert_eq!(mcol["result"]["structuredContent"]["cage"]["host_category"], "StructuralColumn");
        assert_eq!(mcol["result"]["structuredContent"]["cage"]["main_bar_count"], 8);

        // 10. Structure workset lease conflict blocks rebar cage authoring (409 & MCP error)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", unix_now_s(), 300).unwrap();
        let blk_req = serde_json::json!({
            "host_element_id": beam_id,
            "mark": "RC-BLK"
        })
        .to_string();
        let (st_blk, _, _) = http_call(s.addr, Method::POST, "/api/studio/rebar/cages", Some(&s.admin_tok), Some(&blk_req)).await;
        assert_eq!(st_blk, StatusCode::CONFLICT);
        let (_, _, b_mblk) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 953,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_rebar_cage",
                    "arguments": { "host_element_id": beam_id, "mark": "RC-BLK" }
                }
            }),
        )
        .await;
        let mblk: serde_json::Value = serde_json::from_slice(&b_mblk).unwrap();
        assert_eq!(mblk["result"]["isError"], true);
    }

    #[tokio::test]
    async fn studio_phase20_site_toposurface_building_pad_cut_fill_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer cannot author toposurfaces or pads (403), can read site schedule (200)
        let topo_req_v = serde_json::json!({
            "name": "Existing Grade",
            "points_m": [[0.0, 0.0, 0.0], [20.0, 0.0, 2.0], [20.0, 20.0, 2.0], [0.0, 20.0, 0.0]]
        })
        .to_string();
        let (st_v, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.viewer_tok), Some(&topo_req_v)).await;
        assert_eq!(st_v, StatusCode::FORBIDDEN);

        let (st_s0, _, b_s0) = http_call(s.addr, Method::GET, "/api/studio/schedules/site", Some(&s.viewer_tok), None).await;
        assert_eq!(st_s0, StatusCode::OK);
        let s0: serde_json::Value = serde_json::from_slice(&b_s0).unwrap();
        assert_eq!(s0["active_toposurfaces"], 0);
        assert_eq!(s0["active_building_pads"], 0);

        // 2. Rejections: collinear points (400), control char in name (400), unknown field (422)
        let collinear = serde_json::json!({
            "name": "Bad Topo",
            "points_m": [[0.0, 0.0, 0.0], [10.0, 0.0, 1.0], [20.0, 0.0, 2.0]]
        })
        .to_string();
        let (st_col, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&collinear)).await;
        assert_eq!(st_col, StatusCode::BAD_REQUEST);

        let ctrl_name = serde_json::json!({
            "name": "Bad\nGrade",
            "points_m": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]
        })
        .to_string();
        let (st_cn, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&ctrl_name)).await;
        assert_eq!(st_cn, StatusCode::BAD_REQUEST);

        let extra_f = serde_json::json!({
            "name": "Bad Extra",
            "points_m": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
            "bogus": 1
        })
        .to_string();
        let (st_ef, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&extra_f)).await;
        assert_eq!(st_ef, StatusCode::UNPROCESSABLE_ENTITY);

        // 3. Create sloped 20m x 20m TIN toposurface (z = 0.0 at x=0 -> z = 2.0 at x=20)
        let (st_t, _, b_t) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&topo_req_v)).await;
        assert_eq!(st_t, StatusCode::CREATED, "topo create failed: {}", String::from_utf8_lossy(&b_t));
        let topo_resp: serde_json::Value = serde_json::from_slice(&b_t).unwrap();
        let topo_id = topo_resp["toposurface"]["toposurface_id"].as_u64().unwrap() as u32;
        assert_eq!(topo_resp["toposurface"]["triangle_count"], 2);
        assert!((topo_resp["toposurface"]["projected_area_m2"].as_f64().unwrap() - 400.0).abs() < 0.1);
        assert!(topo_resp["toposurface"]["surface_area_m2"].as_f64().unwrap() > 401.5);
        assert!((topo_resp["toposurface"]["relief_m"].as_f64().unwrap() - 2.0).abs() < 0.01);

        // Duplicate active name rejected (409)
        let (st_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&topo_req_v)).await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        // 4. Pad rejections: unknown topo (404), self-intersecting bowtie (400), pad outside TIN hull (400)
        let bad_topo_pad = serde_json::json!({
            "name": "Missing Topo Pad",
            "toposurface_id": 999999,
            "boundary_xy_m": [[2.0, 2.0], [12.0, 2.0], [12.0, 12.0], [2.0, 12.0]]
        })
        .to_string();
        let (st_btp, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/pads", Some(&s.admin_tok), Some(&bad_topo_pad)).await;
        assert_eq!(st_btp, StatusCode::NOT_FOUND);

        let bowtie_pad = serde_json::json!({
            "name": "Bowtie Pad",
            "toposurface_id": topo_id,
            "boundary_xy_m": [[2.0, 2.0], [12.0, 12.0], [12.0, 2.0], [2.0, 12.0]]
        })
        .to_string();
        let (st_bow, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/pads", Some(&s.admin_tok), Some(&bowtie_pad)).await;
        assert_eq!(st_bow, StatusCode::BAD_REQUEST);

        let outside_pad = serde_json::json!({
            "name": "Offsite Pad",
            "toposurface_id": topo_id,
            "boundary_xy_m": [[50.0, 50.0], [60.0, 50.0], [60.0, 60.0], [50.0, 60.0]]
        })
        .to_string();
        let (st_out, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/pads", Some(&s.admin_tok), Some(&outside_pad)).await;
        assert_eq!(st_out, StatusCode::BAD_REQUEST);

        // 5. Create 10m x 10m Building Pad at elevation_offset_m = 1.30, thickness_m = 0.30 -> underside_z = 1.00m
        // Across x in [5, 15], terrain varies linearly from z=0.5m to z=1.5m (mean 1.0m) -> balanced cut & fill!
        let pad_req = serde_json::json!({
            "name": "Main Building Pad",
            "toposurface_id": topo_id,
            "elevation_offset_m": 1.30,
            "thickness_m": 0.30,
            "boundary_xy_m": [[5.0, 5.0], [15.0, 5.0], [15.0, 15.0], [5.0, 15.0]]
        })
        .to_string();
        let (st_p, _, b_p) = http_call(s.addr, Method::POST, "/api/studio/site/pads", Some(&s.admin_tok), Some(&pad_req)).await;
        assert_eq!(st_p, StatusCode::CREATED, "pad create failed: {}", String::from_utf8_lossy(&b_p));
        let pad_resp: serde_json::Value = serde_json::from_slice(&b_p).unwrap();
        assert!((pad_resp["pad"]["area_m2"].as_f64().unwrap() - 100.0).abs() < 0.1);
        let cut = pad_resp["pad"]["cut_m3"].as_f64().unwrap();
        let fill = pad_resp["pad"]["fill_m3"].as_f64().unwrap();
        assert!(cut > 10.0 && fill > 10.0, "expected both cut ({cut}) and fill ({fill}) > 10 m3");
        assert!((cut - fill).abs() < 1.0, "expected balanced cut/fill, got cut={cut}, fill={fill}");
        assert_eq!(pad_resp["pad"]["balance_status"], "balanced");

        // 6. Live Site & Earthworks Schedule
        let (st_sch, _, b_sch) = http_call(s.addr, Method::GET, "/api/studio/schedules/site", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sch, StatusCode::OK);
        let sch: serde_json::Value = serde_json::from_slice(&b_sch).unwrap();
        assert_eq!(sch["active_toposurfaces"], 1);
        assert_eq!(sch["active_building_pads"], 1);
        assert!(sch["total_cut_m3"].as_f64().unwrap() > 10.0);
        assert!(sch["total_fill_m3"].as_f64().unwrap() > 10.0);

        // 7. Native IFC4 export emits IFCGEOGRAPHICELEMENT (.TERRAIN.) + IFCSLAB (.BASESLAB.) & .rvt export succeeds
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.contains("IFCGEOGRAPHICELEMENT("), "expected IFCGEOGRAPHICELEMENT in IFC4 export");
        assert!(ifc_text.contains(".TERRAIN."), "expected .TERRAIN. predefined type in IFC4 export");
        assert!(ifc_text.contains(".BASESLAB."), "expected .BASESLAB. predefined type in IFC4 export");

        let (st_rvt, _, b_rvt) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rvt, StatusCode::OK);
        assert!(b_rvt.len() > 2048);

        // 8. 1-step Undo removes pad, second Undo removes topo; Redo restores both
        let (st_u1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u1, StatusCode::OK);
        let (_, _, b_su1) = http_call(s.addr, Method::GET, "/api/studio/schedules/site", Some(&s.viewer_tok), None).await;
        let su1: serde_json::Value = serde_json::from_slice(&b_su1).unwrap();
        assert_eq!(su1["active_toposurfaces"], 1);
        assert_eq!(su1["active_building_pads"], 0);

        let (st_u2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u2, StatusCode::OK);
        let (_, _, b_su2) = http_call(s.addr, Method::GET, "/api/studio/schedules/site", Some(&s.viewer_tok), None).await;
        let su2: serde_json::Value = serde_json::from_slice(&b_su2).unwrap();
        assert_eq!(su2["active_toposurfaces"], 0);

        let (st_r1, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r1, StatusCode::OK);
        let (st_r2, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r2, StatusCode::OK);
        let (_, _, b_sr2) = http_call(s.addr, Method::GET, "/api/studio/schedules/site", Some(&s.viewer_tok), None).await;
        let sr2: serde_json::Value = serde_json::from_slice(&b_sr2).unwrap();
        assert_eq!(sr2["active_toposurfaces"], 1);
        assert_eq!(sr2["active_building_pads"], 1);

        // 9. MCP tools #40-#42: list site schedule, create topo + pad via MCP, viewer denied
        let (_, _, b_mlist) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 960,
                "method": "tools/call",
                "params": { "name": "revcraft_list_site_schedule", "arguments": {} }
            }),
        )
        .await;
        let mlist: serde_json::Value = serde_json::from_slice(&b_mlist).unwrap();
        assert_eq!(mlist["result"]["isError"], false);
        assert_eq!(mlist["result"]["structuredContent"]["active_building_pads"], 1);

        let (_, _, b_mview) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 961,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_toposurface",
                    "arguments": {
                        "name": "Viewer Topo",
                        "points_m": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]
                    }
                }
            }),
        )
        .await;
        let mview: serde_json::Value = serde_json::from_slice(&b_mview).unwrap();
        assert_eq!(mview["result"]["isError"], true);

        let (_, _, b_mpad) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 962,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_building_pad",
                    "arguments": {
                        "name": "North Annex Pad",
                        "toposurface_id": topo_id,
                        "elevation_offset_m": 0.50,
                        "thickness_m": 0.25,
                        "boundary_xy_m": [[12.0, 2.0], [18.0, 2.0], [18.0, 8.0], [12.0, 8.0]]
                    }
                }
            }),
        )
        .await;
        let mpad: serde_json::Value = serde_json::from_slice(&b_mpad).unwrap();
        assert_eq!(mpad["result"]["isError"], false, "MCP pad failed: {mpad}");
        assert_eq!(mpad["result"]["structuredContent"]["pad"]["balance_status"], "net_cut_export");

        // 10. Architecture workset lease blocks topo/pad authoring (409)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let blk_topo = serde_json::json!({
            "name": "Blocked Topo",
            "points_m": [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 5.0, 0.0]]
        })
        .to_string();
        let (st_blk, _, _) = http_call(s.addr, Method::POST, "/api/studio/site/toposurfaces", Some(&s.admin_tok), Some(&blk_topo)).await;
        assert_eq!(st_blk, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase21_4d_cpm_schedule_5d_qto_cost_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // 1. Viewer denied on POST /api/studio/schedule4d/tasks (403) and POST /api/studio/schedule4d/cost-rates (403)
        let t1_req = serde_json::json!({
            "wbs_code": "2.1",
            "name": "Foundation Excavation",
            "start_day": 0,
            "duration_days": 10,
            "predecessor_task_ids": [],
            "element_ids": [],
            "percent_complete": 100.0
        })
        .to_string();
        let (st_v, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.viewer_tok), Some(&t1_req)).await;
        assert_eq!(st_v, StatusCode::FORBIDDEN);
        let viewer_cr = serde_json::json!({
            "classification_code": "04-99-00",
            "description": "Viewer Denied Rate",
            "category": "Wall",
            "unit": "m2",
            "unit_cost": 100.0,
            "currency": "USD"
        })
        .to_string();
        let (st_vcr, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.viewer_tok), Some(&viewer_cr)).await;
        assert_eq!(st_vcr, StatusCode::FORBIDDEN);

        // 2. Create a Wall so 4D element linking & 5D QTO cost takeoff have real placed geometry
        let wall_req = serde_json::json!({
            "category": "Wall",
            "x_m": 0.0,
            "y_m": 0.0,
            "z_m": 0.0,
            "length_x_m": 10.0,
            "width_y_m": 0.25,
            "height_z_m": 3.0
        })
        .to_string();
        let (st_w, _, b_w) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&wall_req)).await;
        assert_eq!(st_w, StatusCode::CREATED);
        let wall_json: serde_json::Value = serde_json::from_slice(&b_w).unwrap();
        let wall_id = wall_json["id"].as_u64().unwrap() as u32;

        // 3. Validation guards: zero duration (400), unknown predecessor (400), unknown element (400), unknown field (422)
        let bad_dur = serde_json::json!({"wbs_code": "0.0", "name": "Zero", "duration_days": 0}).to_string();
        let (st_bd, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&bad_dur)).await;
        assert_eq!(st_bd, StatusCode::BAD_REQUEST);

        let bad_pred = serde_json::json!({
            "wbs_code": "0.1",
            "name": "Bad Pred",
            "duration_days": 2,
            "predecessor_task_ids": [999999]
        })
        .to_string();
        let (st_bp, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&bad_pred)).await;
        assert_eq!(st_bp, StatusCode::BAD_REQUEST);

        let bad_elem = serde_json::json!({
            "wbs_code": "0.2",
            "name": "Bad Elem",
            "duration_days": 2,
            "element_ids": [999999]
        })
        .to_string();
        let (st_be, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&bad_elem)).await;
        assert_eq!(st_be, StatusCode::BAD_REQUEST);

        let extra_f = serde_json::json!({
            "wbs_code": "0.3",
            "name": "Extra",
            "duration_days": 2,
            "rogue": true
        })
        .to_string();
        let (st_ef, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&extra_f)).await;
        assert_eq!(st_ef, StatusCode::UNPROCESSABLE_ENTITY);

        // 4. Create 3-task CPM sub-network alongside seeded 24d schedule (1.1 10d -> 1.2 14d):
        //    2.1 (10d) -> 2.2 (20d, linked to wall_id, drives project to 30d critical path)
        //    2.1 (10d) -> 2.3 (4d, ES=10, EF=14, LS=26, LF=30, float=16, non-critical)
        let (st_t1, _, b_t1) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&t1_req)).await;
        assert_eq!(st_t1, StatusCode::CREATED, "t1 failed: {}", String::from_utf8_lossy(&b_t1));
        let j_t1: serde_json::Value = serde_json::from_slice(&b_t1).unwrap();
        let t1_id = j_t1["task"]["id"].as_u64().unwrap() as u32;
        assert_eq!(j_t1["project_duration_days"], 24);
        assert_eq!(j_t1["task"]["is_critical"], false);

        // Duplicate WBS code rejected (409)
        let (st_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&t1_req)).await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        let t2_req = serde_json::json!({
            "wbs_code": "2.2",
            "name": "Concrete Wall Framing",
            "start_day": 0,
            "duration_days": 20,
            "predecessor_task_ids": [t1_id],
            "element_ids": [wall_id],
            "percent_complete": 50.0
        })
        .to_string();
        let (st_t2, _, b_t2) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&t2_req)).await;
        assert_eq!(st_t2, StatusCode::CREATED, "t2 failed: {}", String::from_utf8_lossy(&b_t2));
        let j_t2: serde_json::Value = serde_json::from_slice(&b_t2).unwrap();
        let t2_id = j_t2["task"]["id"].as_u64().unwrap() as u32;
        assert_eq!(j_t2["project_duration_days"], 30);
        assert_eq!(j_t2["task"]["early_start"], 10);
        assert_eq!(j_t2["task"]["early_finish"], 30);
        assert_eq!(j_t2["task"]["total_float"], 0);
        assert_eq!(j_t2["task"]["is_critical"], true);

        let t3_req = serde_json::json!({
            "wbs_code": "2.3",
            "name": "Site Grading",
            "start_day": 0,
            "duration_days": 4,
            "predecessor_task_ids": [t1_id],
            "element_ids": [],
            "percent_complete": 25.0
        })
        .to_string();
        let (st_t3, _, b_t3) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&t3_req)).await;
        assert_eq!(st_t3, StatusCode::CREATED, "t3 failed: {}", String::from_utf8_lossy(&b_t3));
        let j_t3: serde_json::Value = serde_json::from_slice(&b_t3).unwrap();
        assert_eq!(j_t3["project_duration_days"], 30);
        assert_eq!(j_t3["task"]["early_start"], 10);
        assert_eq!(j_t3["task"]["early_finish"], 14);
        assert_eq!(j_t3["task"]["late_start"], 26);
        assert_eq!(j_t3["task"]["late_finish"], 30);
        assert_eq!(j_t3["task"]["total_float"], 16);
        assert_eq!(j_t3["task"]["is_critical"], false);

        // 5. Create 5D CSI MasterFormat cost rate for Wall (m2) with 10% waste (seeded has 2 rates)
        let cr_req = serde_json::json!({
            "classification_code": "04-20-00",
            "description": "Unit Masonry Concrete Wall Veneer",
            "category": "Wall",
            "unit": "m2",
            "unit_cost": 120.0,
            "currency": "USD",
            "waste_factor_pct": 10.0
        })
        .to_string();
        let (st_cr, _, b_cr) =
            http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.admin_tok), Some(&cr_req)).await;
        assert_eq!(st_cr, StatusCode::CREATED, "cost_rate failed: {}", String::from_utf8_lossy(&b_cr));
        let j_cr: serde_json::Value = serde_json::from_slice(&b_cr).unwrap();
        assert!(j_cr["cost_rate"]["matched_element_count"].as_u64().unwrap() >= 1);
        let total_cost = j_cr["cost_rate"]["total_cost"].as_f64().unwrap();
        assert!(total_cost > 0.0, "expected positive 5D QTO wall cost, got {total_cost}");
        assert!(j_cr["totals_by_currency"]["USD"].as_f64().unwrap() > 0.0);

        // Duplicate classification_code rejected (409); invalid/unknown currency rejected (400)
        let (st_cr_dup, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.admin_tok), Some(&cr_req)).await;
        assert_eq!(st_cr_dup, StatusCode::CONFLICT);
        let bad_curr = serde_json::json!({
            "classification_code": "04-21-00",
            "description": "Bad Currency",
            "category": "Wall",
            "unit": "m2",
            "unit_cost": 50.0,
            "currency": "us"
        })
        .to_string();
        let (st_bc, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.admin_tok), Some(&bad_curr)).await;
        assert_eq!(st_bc, StatusCode::BAD_REQUEST);
        let fake_curr = serde_json::json!({
            "classification_code": "04-22-00",
            "description": "Fake ISO Currency",
            "category": "Wall",
            "unit": "m2",
            "unit_cost": 50.0,
            "currency": "ZZZ"
        })
        .to_string();
        let (st_fc, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.admin_tok), Some(&fake_curr)).await;
        assert_eq!(st_fc, StatusCode::BAD_REQUEST);

        // 6. GET /api/studio/schedules/4d5d (Viewer+): 2 seeded + 3 authored = 5 tasks; 2 critical (2.1 & 2.2); 2 seeded + 1 authored = 3 cost rates
        let (st_s, _, b_s) = http_call(s.addr, Method::GET, "/api/studio/schedules/4d5d", Some(&s.viewer_tok), None).await;
        assert_eq!(st_s, StatusCode::OK);
        let sched: serde_json::Value = serde_json::from_slice(&b_s).unwrap();
        assert_eq!(sched["task_count"], 5);
        assert_eq!(sched["critical_task_count"], 2);
        assert_eq!(sched["project_duration_days"], 30);
        assert_eq!(sched["cost_rate_count"], 3);
        let wpct = sched["weighted_percent_complete"].as_f64().unwrap();
        let usd_tot = sched["totals_by_currency"]["USD"].as_f64().unwrap();
        let usd_ev = sched["schedule_weighted_earned_value_by_currency"]["USD"].as_f64().unwrap();
        assert!((wpct - 64.31).abs() < 0.05, "expected weighted_percent_complete ~64.31, got {wpct}");
        assert!(
            (usd_ev - (usd_tot * wpct / 100.0)).abs() < 0.05,
            "expected schedule_weighted_earned_value ~{}, got {usd_ev}",
            usd_tot * wpct / 100.0
        );

        // 7. Native IFC4 export emits IFC4 ADD2 TC1-valid 4D/5D STEP entities
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(
            ifc_text.contains("IFCWORKSCHEDULE(") && ifc_text.contains("'2026-01-01T00:00:00',$,.PLANNED.);"),
            "invalid IFCWORKSCHEDULE in IFC4 export"
        );
        assert!(ifc_text.contains("IFCTASKTIME($,$,$,.WORKTIME.,'P20D',"), "invalid IFCTASKTIME attribute slots in IFC4 export");
        assert!(
            ifc_text.contains("IFCTASK(") && ifc_text.contains(",$,$,'2.2',$,$,$,.F.,$,"),
            "invalid IFCTASK 13-attr schema in IFC4 export"
        );
        assert!(ifc_text.contains("IFCRELASSIGNSTOCONTROL("), "missing IFCRELASSIGNSTOCONTROL in IFC4 export");
        assert!(ifc_text.contains("IFCRELSEQUENCE("), "missing IFCRELSEQUENCE in IFC4 export");
        assert!(ifc_text.contains("IFCRELASSIGNSTOPROCESS("), "missing IFCRELASSIGNSTOPROCESS in IFC4 export");
        assert!(
            ifc_text.contains("IFCCOSTSCHEDULE(") && ifc_text.contains("'CSI MasterFormat',$,.BUDGET.,$,$,$);"),
            "invalid IFCCOSTSCHEDULE in IFC4 export"
        );
        assert!(
            ifc_text.contains("IFCCOSTITEM(") && ifc_text.contains(",$,$,'04-20-00',$,(#"),
            "invalid IFCCOSTITEM 9-attr schema in IFC4 export"
        );

        // 8. 1-Step Undo/Redo restores cost rate, tasks, and recomputed CPM project duration (30 -> 24 -> 30)
        for _ in 0..3 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (_, _, b_su) = http_call(s.addr, Method::GET, "/api/studio/schedules/4d5d", Some(&s.viewer_tok), None).await;
        let su: serde_json::Value = serde_json::from_slice(&b_su).unwrap();
        assert_eq!(su["cost_rate_count"], 2);
        assert_eq!(su["task_count"], 3);
        assert_eq!(su["project_duration_days"], 24);

        for _ in 0..3 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (_, _, b_sr) = http_call(s.addr, Method::GET, "/api/studio/schedules/4d5d", Some(&s.viewer_tok), None).await;
        let sr: serde_json::Value = serde_json::from_slice(&b_sr).unwrap();
        assert_eq!(sr["cost_rate_count"], 3);
        assert_eq!(sr["task_count"], 5);
        assert_eq!(sr["project_duration_days"], 30);

        // 9. MCP tools #43-#45: list 4D/5D schedule, Viewer RBAC denial on #43 & #44, unknown-key rejection, Admin create task & cost rate
        let (_, _, b_mlist) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 970,
                "method": "tools/call",
                "params": { "name": "revcraft_list_4d5d_schedule", "arguments": {} }
            }),
        )
        .await;
        let mlist: serde_json::Value = serde_json::from_slice(&b_mlist).unwrap();
        assert_eq!(mlist["result"]["isError"], false);
        assert_eq!(mlist["result"]["structuredContent"]["project_duration_days"], 30);

        let (_, _, b_mview) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 971,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_schedule_task_4d",
                    "arguments": { "wbs_code": "9.1", "name": "Viewer Task", "duration_days": 3 }
                }
            }),
        )
        .await;
        let mview: serde_json::Value = serde_json::from_slice(&b_mview).unwrap();
        assert_eq!(mview["result"]["isError"], true);

        let (_, _, b_mview_cr) = mcp_post(
            s.addr,
            Some(&s.viewer_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 974,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_cost_rate",
                    "arguments": {
                        "classification_code": "09-99-00",
                        "description": "Viewer Denied",
                        "category": "Wall",
                        "unit": "m2",
                        "unit_cost": 10.0,
                        "currency": "USD"
                    }
                }
            }),
        )
        .await;
        let mview_cr: serde_json::Value = serde_json::from_slice(&b_mview_cr).unwrap();
        assert_eq!(mview_cr["result"]["isError"], true);

        let (_, _, b_munk) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 975,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_schedule_task_4d",
                    "arguments": { "wbs_code": "9.2", "name": "Unknown Key", "duration_days": 2, "rogue": true }
                }
            }),
        )
        .await;
        let munk: serde_json::Value = serde_json::from_slice(&b_munk).unwrap();
        assert_eq!(munk["result"]["isError"], true);

        let (_, _, b_mtask) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 972,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_schedule_task_4d",
                    "arguments": {
                        "wbs_code": "2.4",
                        "name": "Closeout Inspection",
                        "duration_days": 3,
                        "predecessor_task_ids": [t2_id],
                        "percent_complete": 0.0
                    }
                }
            }),
        )
        .await;
        let mtask: serde_json::Value = serde_json::from_slice(&b_mtask).unwrap();
        assert_eq!(mtask["result"]["isError"], false, "MCP task failed: {mtask}");
        assert_eq!(mtask["result"]["structuredContent"]["project_duration_days"], 33);

        let (_, _, b_mcr) = mcp_post(
            s.addr,
            Some(&s.admin_tok),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 973,
                "method": "tools/call",
                "params": {
                    "name": "revcraft_create_cost_rate",
                    "arguments": {
                        "classification_code": "09-90-00",
                        "description": "Wall Painting",
                        "category": "Wall",
                        "unit": "m2",
                        "unit_cost": 18.5,
                        "currency": "EUR",
                        "waste_factor_pct": 5.0
                    }
                }
            }),
        )
        .await;
        let mcr: serde_json::Value = serde_json::from_slice(&b_mcr).unwrap();
        assert_eq!(mcr["result"]["isError"], false, "MCP cost_rate failed: {mcr}");
        assert!(mcr["result"]["structuredContent"]["totals_by_currency"]["EUR"].as_f64().unwrap() > 0.0);

        // 10. Architecture workset lease blocks both 4D task and 5D cost rate authoring (409)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let blk_task = serde_json::json!({"wbs_code": "3.0", "name": "Blocked Task", "duration_days": 2}).to_string();
        let (st_blk, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/tasks", Some(&s.admin_tok), Some(&blk_task)).await;
        assert_eq!(st_blk, StatusCode::CONFLICT);
        let blk_cr = serde_json::json!({
            "classification_code": "09-95-00",
            "description": "Blocked Rate",
            "category": "Wall",
            "unit": "m2",
            "unit_cost": 20.0,
            "currency": "USD"
        })
        .to_string();
        let (st_blk_cr, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule4d/cost-rates", Some(&s.admin_tok), Some(&blk_cr)).await;
        assert_eq!(st_blk_cr, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase22_bem_energy_spaces_hvac_zones_daylight_gbxml_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        let sp1_req = serde_json::json!({
            "name": "Office 101",
            "number": "SP-101",
            "condition": "conditioned",
            "floor_area_m2": 100.0,
            "volume_m3": 320.0,
            "occupant_count": 8.0,
            "lighting_w_m2": 7.5,
            "equipment_w_m2": 10.0,
            "outdoor_air_l_s_person": 8.5,
            "heating_setpoint_c": 20.0,
            "cooling_setpoint_c": 24.0,
            "infiltration_ach": 0.25,
            "interior_reflectance": 0.55,
            "sky_angle_deg": 80.0,
            "maintenance_factor": 0.85,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [10.0, 10.0, 3.2],
            "envelope_surfaces": [
                { "kind": "exterior_wall", "area_m2": 48.0, "u_value_w_m2k": 0.28, "azimuth_deg": 180.0, "tilt_deg": 90.0 },
                { "kind": "glazing", "area_m2": 12.0, "u_value_w_m2k": 1.80, "shgc": 0.32, "visible_transmittance": 0.68, "azimuth_deg": 180.0, "tilt_deg": 90.0 },
                { "kind": "roof", "area_m2": 100.0, "u_value_w_m2k": 0.16, "azimuth_deg": 0.0, "tilt_deg": 0.0 }
            ]
        })
        .to_string();

        // 1. Viewer denied on POST /api/studio/energy/spaces (403) and POST /api/studio/energy/zones (403)
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.viewer_tok), Some(&sp1_req)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);
        let z_v_req = serde_json::json!({
            "name": "Viewer Zone",
            "service_kind": "vav",
            "space_ids": [1],
            "design_supply_airflow_l_s": 250.0,
            "cooling_capacity_w": 5000.0,
            "heating_capacity_w": 5000.0
        })
        .to_string();
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/zones", Some(&s.viewer_tok), Some(&z_v_req)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);

        // 2. Validation guards (400): bad setpoints, glazing missing shgc, unknown field, bad level_id
        let bad_sp = serde_json::json!({
            "name": "Bad Setpoint",
            "number": "SP-BAD1",
            "floor_area_m2": 50.0,
            "volume_m3": 150.0,
            "heating_setpoint_c": 24.0,
            "cooling_setpoint_c": 22.0,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [5.0, 10.0, 3.0],
            "envelope_surfaces": []
        })
        .to_string();
        let (st_bs, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&bad_sp)).await;
        assert_eq!(st_bs, StatusCode::BAD_REQUEST);

        let no_shgc = serde_json::json!({
            "name": "No SHGC",
            "number": "SP-BAD2",
            "floor_area_m2": 50.0,
            "volume_m3": 150.0,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [5.0, 10.0, 3.0],
            "envelope_surfaces": [
                { "kind": "glazing", "area_m2": 8.0, "u_value_w_m2k": 1.9, "azimuth_deg": 180.0, "tilt_deg": 90.0 }
            ]
        })
        .to_string();
        let (st_ns, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&no_shgc)).await;
        assert_eq!(st_ns, StatusCode::BAD_REQUEST);

        let extra_f = serde_json::json!({
            "name": "Extra",
            "number": "SP-EXT",
            "floor_area_m2": 50.0,
            "volume_m3": 150.0,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [5.0, 10.0, 3.0],
            "envelope_surfaces": [],
            "rogue": true
        })
        .to_string();
        let (st_ef, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&extra_f)).await;
        assert_eq!(st_ef, StatusCode::UNPROCESSABLE_ENTITY);

        let bad_lvl = serde_json::json!({
            "name": "Bad Level",
            "number": "SP-BLV",
            "level_id": 999_999,
            "floor_area_m2": 50.0,
            "volume_m3": 150.0,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [5.0, 10.0, 3.0],
            "envelope_surfaces": []
        })
        .to_string();
        let (st_bl, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&bad_lvl)).await;
        assert_eq!(st_bl, StatusCode::BAD_REQUEST);

        // 3. Author Space #1 (NYCECC-2020 compliant) & reject duplicate number (409)
        let (st_sp1, _, b_sp1) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&sp1_req)).await;
        assert_eq!(st_sp1, StatusCode::CREATED, "sp1 failed: {}", String::from_utf8_lossy(&b_sp1));
        let j_sp1: serde_json::Value = serde_json::from_slice(&b_sp1).unwrap();
        let sp1_id = j_sp1["space_id"].as_u64().unwrap() as u32;
        assert_eq!(j_sp1["envelope_compliant"], true);

        let (st_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&sp1_req)).await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        // 4. Author Space #2 (non-compliant envelope + LPD violation)
        let sp2_req = serde_json::json!({
            "name": "Lobby 102",
            "number": "SP-102",
            "condition": "conditioned",
            "floor_area_m2": 80.0,
            "volume_m3": 280.0,
            "occupant_count": 12.0,
            "lighting_w_m2": 12.0,
            "equipment_w_m2": 8.0,
            "outdoor_air_l_s_person": 10.0,
            "heating_setpoint_c": 20.0,
            "cooling_setpoint_c": 24.0,
            "infiltration_ach": 0.4,
            "bbox_min_m": [10.0, 0.0, 0.0],
            "bbox_max_m": [18.0, 10.0, 3.5],
            "envelope_surfaces": [
                { "kind": "exterior_wall", "area_m2": 30.0, "u_value_w_m2k": 0.40, "azimuth_deg": 90.0, "tilt_deg": 90.0 },
                { "kind": "glazing", "area_m2": 18.0, "u_value_w_m2k": 2.60, "shgc": 0.45, "visible_transmittance": 0.72, "azimuth_deg": 90.0, "tilt_deg": 90.0 }
            ]
        })
        .to_string();
        let (st_sp2, _, b_sp2) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&sp2_req)).await;
        assert_eq!(st_sp2, StatusCode::CREATED, "sp2 failed: {}", String::from_utf8_lossy(&b_sp2));
        let j_sp2: serde_json::Value = serde_json::from_slice(&b_sp2).unwrap();
        let sp2_id = j_sp2["space_id"].as_u64().unwrap() as u32;

        // 5. Author HVAC Zone #1 (deliberately undersized cooling) & reject duplicate name (409) & bad space_id (400)
        let bad_z = serde_json::json!({
            "name": "Ghost Zone",
            "service_kind": "vav",
            "space_ids": [888_888],
            "design_supply_airflow_l_s": 200.0,
            "cooling_capacity_w": 5000.0,
            "heating_capacity_w": 5000.0
        })
        .to_string();
        let (st_bz, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/zones", Some(&s.admin_tok), Some(&bad_z)).await;
        assert_eq!(st_bz, StatusCode::BAD_REQUEST);

        let z1_req = serde_json::json!({
            "name": "North VAV Zone",
            "service_kind": "vav",
            "space_ids": [sp1_id, sp2_id],
            "design_supply_airflow_l_s": 600.0,
            "cooling_capacity_w": 2000.0,
            "heating_capacity_w": 30000.0
        })
        .to_string();
        let (st_z1, _, b_z1) = http_call(s.addr, Method::POST, "/api/studio/energy/zones", Some(&s.admin_tok), Some(&z1_req)).await;
        assert_eq!(st_z1, StatusCode::CREATED, "z1 failed: {}", String::from_utf8_lossy(&b_z1));
        let (st_zdup, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/zones", Some(&s.admin_tok), Some(&z1_req)).await;
        assert_eq!(st_zdup, StatusCode::CONFLICT);

        // 6. Live Energy & Daylight Schedule (NYCECC-2020 + ASHRAE 90.1 + invalid code 400)
        let (st_bc, _, _) = http_call(s.addr, Method::GET, "/api/studio/schedules/energy?code=bogus", Some(&s.viewer_tok), None).await;
        assert_eq!(st_bc, StatusCode::BAD_REQUEST);

        let (st_sc, _, b_sc) = http_call(s.addr, Method::GET, "/api/studio/schedules/energy", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc, StatusCode::OK, "energy schedule failed: {}", String::from_utf8_lossy(&b_sc));
        let sc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert_eq!(sc["code_preset"], "NYCECC-2020-4A");
        assert_eq!(sc["space_count"], 2);
        assert_eq!(sc["zone_count"], 1);
        assert_eq!(sc["lpd_violations"], 1);
        assert_eq!(sc["envelope_compliant"], false);
        assert!(sc["envelope_violations"].as_u64().unwrap() >= 3);
        assert!(sc["annual_heating_kwh"].as_f64().unwrap() > 0.0);
        assert!(sc["annual_cooling_kwh"].as_f64().unwrap() > 0.0);
        let eui_si = sc["eui_kwh_m2_yr"].as_f64().unwrap();
        let eui_ip = sc["eui_kbtu_ft2_yr"].as_f64().unwrap();
        assert!(eui_si > 0.0);
        assert!((eui_ip - eui_si * 0.316_998).abs() < 0.05, "EUI IP/SI mismatch: {eui_ip} vs {eui_si}");
        assert_eq!(sc["zones"][0]["undersized_cooling"], true);
        assert_eq!(sc["zones"][0]["undersized_heating"], false);
        assert!(sc["spaces"][0]["daylight_factor_pct"].as_f64().unwrap() > 0.0);

        let (st_ash, _, b_ash) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/energy?code=ashrae901", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ash, StatusCode::OK);
        let ash: serde_json::Value = serde_json::from_slice(&b_ash).unwrap();
        assert_eq!(ash["code_preset"], "ASHRAE-90.1-2022-4A");

        // 7. gbXML 6.01 Export
        let (st_gb, _, b_gb) = http_call(s.addr, Method::GET, "/api/studio/export/gbxml", Some(&s.viewer_tok), None).await;
        assert_eq!(st_gb, StatusCode::OK);
        let gb_text = String::from_utf8(b_gb).unwrap();
        assert!(gb_text.contains("<gbXML version=\"6.01\""));
        assert!(gb_text.contains("Office 101"));
        assert!(gb_text.contains("<Zone id=\"zone-"));

        // 8. Native IFC4 ADD2 TC1 Export (IFCSPACE, 6-attr IFCZONE, IFCRELASSIGNSTOGROUP, Pset_SpaceThermalRequirements)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8(b_ifc).unwrap();
        assert!(ifc_text.contains("IFCSPACE("));
        assert!(ifc_text.contains("IFCZONE(") && ifc_text.contains(",'North VAV Zone',$,'VAV',$);"), "IFCZONE 6-attr check failed");
        assert!(ifc_text.contains("IFCRELASSIGNSTOGROUP("));
        assert!(ifc_text.contains("'Pset_SpaceThermalRequirements'"));
        assert!(ifc_text.contains("'SpaceTemperatureMin'"));
        assert!(ifc_text.contains("'SpaceTemperatureMax'"));
        assert!(ifc_text.contains("'AirConditioning'"));
        assert!(!ifc_text.contains("NaturalVentilationRate"), "NaturalVentilationRate should not be emitted for infiltration_ach");
        assert!(ifc_text.contains("IFCTHERMODYNAMICTEMPERATUREMEASURE("));
        assert!(ifc_text.contains("IFCRELDEFINESBYPROPERTIES("));

        // 8b. Verify ISO 13790 hot-outdoor-air cooling gain when t_ext > cooling_setpoint_c (zero internal/solar gains still has positive July/Aug cooling load)
        let zero_gain_sp = serde_json::json!({
            "name": "Zero Gain Vault", "number": "SP-104",
            "floor_area_m2": 50.0, "volume_m3": 150.0,
            "occupant_count": 0.0, "lighting_w_m2": 0.0, "equipment_w_m2": 0.0,
            "heating_setpoint_c": 20.0, "cooling_setpoint_c": 24.0, "infiltration_ach": 0.5,
            "bbox_min_m": [40.0, 0.0, 0.0], "bbox_max_m": [45.0, 10.0, 3.0],
            "envelope_surfaces": [
                { "kind": "exterior_wall", "area_m2": 30.0, "u_value_w_m2k": 0.30, "azimuth_deg": 0.0, "tilt_deg": 90.0 }
            ]
        })
        .to_string();
        let (st_zg, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&zero_gain_sp)).await;
        assert_eq!(st_zg, StatusCode::CREATED);
        let (_, _, b_sc_zg) = http_call(s.addr, Method::GET, "/api/studio/schedules/energy", Some(&s.viewer_tok), None).await;
        let sc_zg: serde_json::Value = serde_json::from_slice(&b_sc_zg).unwrap();
        let zg_row = sc_zg["spaces"].as_array().unwrap().iter().find(|r| r["number"] == "SP-104").unwrap();
        assert!(
            zg_row["annual_cooling_kwh"].as_f64().unwrap() > 0.0,
            "July/Aug t_ext (25.6C/24.9C) > 24.0C must yield positive cooling load even with zero internal/solar gains"
        );
        let (st_uzg, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_uzg, StatusCode::OK);

        // 8c. Verify revcraft_create_energy_space MCP schema integrity (no silent fallback)
        let mcp_tools_req = serde_json::json!({"jsonrpc": "2.0", "id": 99, "method": "tools/list", "params": {}}).to_string();
        let (_, _, b_tl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_tools_req)).await;
        let tl: serde_json::Value = serde_json::from_slice(&b_tl).unwrap();
        let sp_tool = tl["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "revcraft_create_energy_space").unwrap();
        assert_eq!(sp_tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(sp_tool["inputSchema"]["required"].as_array().unwrap().len(), 6);
        assert_eq!(sp_tool["inputSchema"]["properties"].as_object().unwrap().len(), 20);

        // 9. 1-Step Undo / Redo across HvacZoneCreated and EnergySpaceCreated
        let (st_u1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u1, StatusCode::OK);
        let (st_u2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u2, StatusCode::OK);
        let (_, _, b_sc_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/energy", Some(&s.viewer_tok), None).await;
        let sc_u: serde_json::Value = serde_json::from_slice(&b_sc_u).unwrap();
        assert_eq!(sc_u["zone_count"], 0);
        assert_eq!(sc_u["space_count"], 1);
        assert_eq!(sc_u["lpd_violations"], 0);
        assert_eq!(sc_u["envelope_compliant"], true);

        let (st_r1, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r1, StatusCode::OK);
        let (st_r2, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r2, StatusCode::OK);
        let (_, _, b_sc_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/energy", Some(&s.viewer_tok), None).await;
        let sc_r: serde_json::Value = serde_json::from_slice(&b_sc_r).unwrap();
        assert_eq!(sc_r["zone_count"], 1);
        assert_eq!(sc_r["space_count"], 2);

        // 10. MCP tools #46-#48: Viewer allowed on #48, denied on #46 & #47, unknown-key rejected, Admin creates Space #3 & Zone #2
        let mcp_list = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "revcraft_list_energy_schedule", "arguments": { "code": "ashrae901" } }
        })
        .to_string();
        let (st_ml, _, b_ml) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_list)).await;
        assert_eq!(st_ml, StatusCode::OK);
        let ml: serde_json::Value = serde_json::from_slice(&b_ml).unwrap();
        assert_eq!(ml["result"]["isError"], false);
        assert_eq!(ml["result"]["structuredContent"]["code_preset"], "ASHRAE-90.1-2022-4A");

        let mcp_v_sp = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "revcraft_create_energy_space", "arguments": {
                "name": "Denied Space", "number": "SP-DENY", "floor_area_m2": 20.0, "volume_m3": 60.0,
                "bbox_min_m": [0.0, 0.0, 0.0], "bbox_max_m": [4.0, 5.0, 3.0], "envelope_surfaces": []
            } }
        })
        .to_string();
        let (_, _, b_mv1) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_v_sp)).await;
        let mv1: serde_json::Value = serde_json::from_slice(&b_mv1).unwrap();
        assert_eq!(mv1["result"]["isError"], true);

        let mcp_v_z = serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "revcraft_create_hvac_zone", "arguments": {
                "name": "Denied Zone", "service_kind": "fcu", "space_ids": [sp1_id],
                "design_supply_airflow_l_s": 100.0, "cooling_capacity_w": 2000.0, "heating_capacity_w": 2000.0
            } }
        })
        .to_string();
        let (_, _, b_mv2) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_v_z)).await;
        let mv2: serde_json::Value = serde_json::from_slice(&b_mv2).unwrap();
        assert_eq!(mv2["result"]["isError"], true);

        let mcp_unk = serde_json::json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "revcraft_create_energy_space", "arguments": {
                "name": "Bad Key", "number": "SP-UNK", "floor_area_m2": 20.0, "volume_m3": 60.0,
                "bbox_min_m": [0.0, 0.0, 0.0], "bbox_max_m": [4.0, 5.0, 3.0], "envelope_surfaces": [], "rogue": true
            } }
        })
        .to_string();
        let (_, _, b_mu) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&mcp_unk)).await;
        let mu: serde_json::Value = serde_json::from_slice(&b_mu).unwrap();
        assert_eq!(mu["result"]["isError"], true);

        let mcp_sp3 = serde_json::json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "revcraft_create_energy_space", "arguments": {
                "name": "Conference 103", "number": "SP-103", "floor_area_m2": 60.0, "volume_m3": 192.0,
                "bbox_min_m": [20.0, 0.0, 0.0], "bbox_max_m": [26.0, 10.0, 3.2],
                "envelope_surfaces": [
                    { "kind": "exterior_wall", "area_m2": 24.0, "u_value_w_m2k": 0.28, "azimuth_deg": 270.0, "tilt_deg": 90.0 },
                    { "kind": "glazing", "area_m2": 6.0, "u_value_w_m2k": 1.85, "shgc": 0.30, "azimuth_deg": 270.0, "tilt_deg": 90.0 }
                ]
            } }
        })
        .to_string();
        let (_, _, b_msp3) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&mcp_sp3)).await;
        let msp3: serde_json::Value = serde_json::from_slice(&b_msp3).unwrap();
        assert_eq!(msp3["result"]["isError"], false, "MCP create_energy_space failed: {msp3}");
        let sp3_id = msp3["result"]["structuredContent"]["space_id"].as_u64().unwrap() as u32;

        let mcp_z2 = serde_json::json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "revcraft_create_hvac_zone", "arguments": {
                "name": "West DOAS Zone", "service_kind": "doas", "space_ids": [sp3_id],
                "design_supply_airflow_l_s": 180.0, "cooling_capacity_w": 15000.0, "heating_capacity_w": 15000.0
            } }
        })
        .to_string();
        let (_, _, b_mz2) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&mcp_z2)).await;
        let mz2: serde_json::Value = serde_json::from_slice(&b_mz2).unwrap();
        assert_eq!(mz2["result"]["isError"], false, "MCP create_hvac_zone failed: {mz2}");
        assert_eq!(mz2["result"]["structuredContent"]["zone_count"], 2);

        // 11. MEP workset lease blocks both energy space and HVAC zone authoring (409)
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", unix_now_s(), 300).unwrap();
        let blk_sp = serde_json::json!({
            "name": "Blocked Space", "number": "SP-BLK", "floor_area_m2": 20.0, "volume_m3": 60.0,
            "bbox_min_m": [30.0, 0.0, 0.0], "bbox_max_m": [34.0, 5.0, 3.0], "envelope_surfaces": []
        })
        .to_string();
        let (st_blk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/spaces", Some(&s.admin_tok), Some(&blk_sp)).await;
        assert_eq!(st_blk1, StatusCode::CONFLICT);
        let blk_z = serde_json::json!({
            "name": "Blocked Zone", "service_kind": "fcu", "space_ids": [sp3_id],
            "design_supply_airflow_l_s": 100.0, "cooling_capacity_w": 5000.0, "heating_capacity_w": 5000.0
        })
        .to_string();
        let (st_blk2, _, _) = http_call(s.addr, Method::POST, "/api/studio/energy/zones", Some(&s.admin_tok), Some(&blk_z)).await;
        assert_eq!(st_blk2, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase23_scan_to_bim_fabrication_spools_renovation_delta_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        // Grab an existing placed element ID & min corner (m) + baseline spool totals from the booted sample project
        let (target_id, ox, oy, oz, base_spools, base_shop_welds, base_field_welds) = {
            let w = s.state.writer.read().unwrap();
            let el = w.elements.iter().find(|e| e.placed).unwrap();
            let sw: u64 = w.fabrication_spools.iter().map(|sp| u64::from(sp.shop_weld_count)).sum();
            let fw: u64 = w.fabrication_spools.iter().map(|sp| u64::from(sp.field_weld_count)).sum();
            (el.id, el.bbox.min[0] * 0.3048, el.bbox.min[1] * 0.3048, el.bbox.min[2] * 0.3048, w.fabrication_spools.len(), sw, fw)
        };

        // 1. Viewer RBAC denied (403) on Phase 23 authoring routes
        let scan_body = serde_json::json!({
            "name": "Level 1 Terrestrial Scan",
            "format": "e57",
            "source_path": "scans/level1_asbuilt.e57",
            "voxel_size_m": 0.25,
            "samples": [
                { "position_m": [ox, oy, oz + 0.002], "intensity": 42000, "classification": 6 },
                { "position_m": [ox + 0.1, oy, oz + 0.004], "intensity": 41500, "classification": 6 },
                { "position_m": [ox + 0.2, oy, oz + 0.003], "intensity": 43000, "classification": 6 },
                { "position_m": [ox + 0.3, oy, oz + 0.005], "intensity": 41000, "classification": 6 }
            ]
        })
        .to_string();
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.viewer_tok), Some(&scan_body)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);

        let spool_body = serde_json::json!({
            "spool_code": "SP-STR-01",
            "name": "North Bay Frame Spool",
            "discipline": "structural_steel",
            "status": "issued_for_fab",
            "material_grade": "ASTM A992",
            "member_element_ids": [target_id],
            "shop_weld_count": 6,
            "field_weld_count": 2,
            "unit_weight_kg_per_m": 45.0
        })
        .to_string();
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.viewer_tok), Some(&spool_body)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);

        let coord_body = serde_json::json!({
            "name": "L1 Multi-Discipline Coordination",
            "clearance_tolerance_m": 0.05,
            "discipline_categories": ["Walls", "Doors", "StructuralFraming"]
        })
        .to_string();
        let (st_v3, _, _) = http_call(s.addr, Method::POST, "/api/studio/coordination/views", Some(&s.viewer_tok), Some(&coord_body)).await;
        assert_eq!(st_v3, StatusCode::FORBIDDEN);

        // 2. Negative validation: path traversal, absolute/Windows paths, bad member IDs, duplicate member IDs -> 400
        for bad_path in ["../etc/passwd.e57", "/etc/passwd.e57", "C:\\scans\\evil.e57"] {
            let bad_scan = serde_json::json!({
                "name": "Evil Scan",
                "format": "e57",
                "source_path": bad_path,
                "voxel_size_m": 0.25,
                "samples": [{ "position_m": [0.0, 0.0, 0.0], "intensity": 100, "classification": 1 }]
            })
            .to_string();
            let (st_bad1, _, _) =
                http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.admin_tok), Some(&bad_scan)).await;
            assert_eq!(st_bad1, StatusCode::BAD_REQUEST, "expected 400 for source_path={bad_path}");
        }

        let bad_spool = serde_json::json!({
            "spool_code": "SP-BAD",
            "name": "Dangling Member",
            "discipline": "piping",
            "status": "detailing",
            "material_grade": "A53 Grade B",
            "member_element_ids": [999_999],
            "shop_weld_count": 1,
            "field_weld_count": 0,
            "unit_weight_kg_per_m": 12.5
        })
        .to_string();
        let (st_bad2, _, _) = http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&bad_spool)).await;
        assert_eq!(st_bad2, StatusCode::BAD_REQUEST);

        let dup_mem_spool = serde_json::json!({
            "spool_code": "SP-DUP-MEM",
            "name": "Duplicate Member",
            "discipline": "piping",
            "status": "detailing",
            "material_grade": "A53 Grade B",
            "member_element_ids": [target_id, target_id],
            "shop_weld_count": 1,
            "field_weld_count": 0,
            "unit_weight_kg_per_m": 12.5
        })
        .to_string();
        let (st_bad3, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&dup_mem_spool)).await;
        assert_eq!(st_bad3, StatusCode::BAD_REQUEST);

        // 3. Admin registers Point Cloud Scan #1 (201)
        let (st_pc, _, b_pc) = http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.admin_tok), Some(&scan_body)).await;
        assert_eq!(st_pc, StatusCode::CREATED, "register point cloud failed: {}", String::from_utf8_lossy(&b_pc));
        let pc_resp: serde_json::Value = serde_json::from_slice(&b_pc).unwrap();
        let scan_id = pc_resp["scan_id"].as_u64().unwrap() as u32;
        assert_eq!(pc_resp["total_points"], 4);
        assert_eq!(pc_resp["matched_points"], 4);
        assert!(pc_resp["occupied_voxels"].as_u64().unwrap() >= 1);
        assert!(pc_resp["p95_deviation_mm"].as_f64().unwrap().is_finite());
        assert!(matches!(pc_resp["usibd_loa"].as_str().unwrap(), "LOA 50" | "LOA 40" | "LOA 30"));

        // 4. Viewer queries Scan-to-BIM deviations (JSON, CSV, Markdown)
        let (st_dev, _, b_dev) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/scan/deviations?scan_id={scan_id}&tolerance_m=0.015"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_dev, StatusCode::OK);
        let dev: serde_json::Value = serde_json::from_slice(&b_dev).unwrap();
        assert_eq!(dev["scan_id"], scan_id);
        assert_eq!(dev["all_within_tolerance"], true);
        assert!(matches!(dev["usibd_loa"].as_str().unwrap(), "LOA 50" | "LOA 40" | "LOA 30"));

        let (st_dev_csv, _, b_dev_csv) =
            http_call(s.addr, Method::GET, &format!("/api/studio/scan/deviations?scan_id={scan_id}&format=csv"), Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st_dev_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_dev_csv).contains("ElementId,Category,Samples"));

        let (st_dev_md, _, b_dev_md) =
            http_call(s.addr, Method::GET, &format!("/api/studio/scan/deviations?scan_id={scan_id}&format=md"), Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st_dev_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_dev_md).contains("### Scan-to-BIM Deviation Report"));

        // 5. Admin creates Fabrication Spool #1 (201) + Viewer queries cut-list schedule (JSON/CSV/MD)
        let (st_sp, _, b_sp) =
            http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&spool_body)).await;
        assert_eq!(st_sp, StatusCode::CREATED, "create spool failed: {}", String::from_utf8_lossy(&b_sp));
        let sp_resp: serde_json::Value = serde_json::from_slice(&b_sp).unwrap();
        assert_eq!(sp_resp["spool_code"], "SP-STR-01");
        assert!(sp_resp["total_length_m"].as_f64().unwrap() > 0.0);
        assert!(sp_resp["total_mass_kg"].as_f64().unwrap() > 0.0);

        let (st_fab, _, b_fab) = http_call(s.addr, Method::GET, "/api/studio/schedules/fabrication", Some(&s.viewer_tok), None).await;
        assert_eq!(st_fab, StatusCode::OK);
        let fab: serde_json::Value = serde_json::from_slice(&b_fab).unwrap();
        assert_eq!(fab["spool_count"], base_spools + 1);
        assert_eq!(fab["total_shop_welds"], base_shop_welds + 6);
        assert_eq!(fab["total_field_welds"], base_field_welds + 2);

        let (st_fab_csv, _, b_fab_csv) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/fabrication?format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_fab_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_fab_csv).contains("SP-STR-01"));

        let (st_fab_md, _, b_fab_md) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/fabrication?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_fab_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_fab_md).contains("SP-STR-01"));

        // Duplicate spool_code -> 409 Conflict
        let (st_sp_dup, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&spool_body)).await;
        assert_eq!(st_sp_dup, StatusCode::CONFLICT);

        // 6. Viewer queries Phased Renovation Delta Schedule (JSON/CSV/MD)
        let (st_ren, _, b_ren) = http_call(s.addr, Method::GET, "/api/studio/schedules/renovation-delta", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ren, StatusCode::OK);
        let ren: serde_json::Value = serde_json::from_slice(&b_ren).unwrap();
        assert!(!ren["rows"].as_array().unwrap().is_empty());

        let (st_ren_md, _, b_ren_md) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/renovation-delta?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ren_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_ren_md).contains("### Phased Renovation Delta Schedule"));

        // 7. Admin creates Coordination View #1 & Viewer evaluates it
        let (st_cv, _, b_cv) =
            http_call(s.addr, Method::POST, "/api/studio/coordination/views", Some(&s.admin_tok), Some(&coord_body)).await;
        assert_eq!(st_cv, StatusCode::CREATED, "create coord view failed: {}", String::from_utf8_lossy(&b_cv));
        let cv_resp: serde_json::Value = serde_json::from_slice(&b_cv).unwrap();
        let coord_view_id = cv_resp["coord_view_id"].as_u64().unwrap() as u32;

        let (st_cv_get, _, b_cv_get) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/coordination/views?coord_view_id={coord_view_id}"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_cv_get, StatusCode::OK);
        let cv_eval: serde_json::Value = serde_json::from_slice(&b_cv_get).unwrap();
        assert_eq!(cv_eval["coord_view_id"], coord_view_id);
        assert!(cv_eval["checked_elements"].as_u64().unwrap() >= 1);

        // 8. Native IFC4 Export contains IFCGROUP, IFCRELASSIGNSTOGROUP, Pset_RevCraftFabricationSpool, Pset_RevCraftPointCloud
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert!(ifc_text.contains("IFCGROUP("), "IFC4 must emit IFCGROUP for fabrication spools and point clouds");
        assert!(ifc_text.contains("'FabricationSpool'"));
        assert!(ifc_text.contains("IFCRELASSIGNSTOGROUP("));
        assert!(ifc_text.contains("'FabricationSpoolMembers'"));
        assert!(ifc_text.contains("'Pset_RevCraftFabricationSpool'"));
        assert!(ifc_text.contains("'PointCloudScan'"));
        assert!(ifc_text.contains("'Pset_RevCraftPointCloud'"));

        // 9. 1-Step Undo / Redo across CoordinationViewCreated, FabricationSpoolCreated, PointCloudCreated
        for _ in 0..3 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (_, _, b_fab_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/fabrication", Some(&s.viewer_tok), None).await;
        let fab_u: serde_json::Value = serde_json::from_slice(&b_fab_u).unwrap();
        assert_eq!(fab_u["spool_count"], base_spools);
        let (st_pc_u, _, _) =
            http_call(s.addr, Method::GET, &format!("/api/studio/scan/deviations?scan_id={scan_id}"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_pc_u, StatusCode::NOT_FOUND);
        let (st_cv_u, _, _) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/coordination/views?coord_view_id={coord_view_id}"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_cv_u, StatusCode::NOT_FOUND);

        for _ in 0..3 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (_, _, b_fab_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/fabrication", Some(&s.viewer_tok), None).await;
        let fab_r: serde_json::Value = serde_json::from_slice(&b_fab_r).unwrap();
        assert_eq!(fab_r["spool_count"], base_spools + 1);
        let (st_pc_r, _, _) =
            http_call(s.addr, Method::GET, &format!("/api/studio/scan/deviations?scan_id={scan_id}"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_pc_r, StatusCode::OK);
        let (st_cv_r, _, _) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/coordination/views?coord_view_id={coord_view_id}"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_cv_r, StatusCode::OK);

        // 9b. Edge cases: 0-matched-points scan (p95_deviation_mm == null, LOA 10) and out-of-tolerance scan
        let unmatched_scan = serde_json::json!({
            "name": "Far Unmatched Scan",
            "format": "e57",
            "source_path": "scans/far_unmatched.e57",
            "voxel_size_m": 0.5,
            "samples": [{ "position_m": [500.0, 500.0, 500.0], "intensity": 1000, "classification": 1 }]
        })
        .to_string();
        let (st_unm, _, b_unm) =
            http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.admin_tok), Some(&unmatched_scan)).await;
        assert_eq!(st_unm, StatusCode::CREATED);
        let unm_resp: serde_json::Value = serde_json::from_slice(&b_unm).unwrap();
        assert_eq!(unm_resp["matched_points"], 0);
        assert!(unm_resp["p95_deviation_mm"].is_null());
        assert_eq!(unm_resp["usibd_loa"], "LOA 10");

        let oot_scan = serde_json::json!({
            "name": "Out Of Tolerance Scan",
            "format": "e57",
            "source_path": "scans/oot.e57",
            "voxel_size_m": 0.25,
            "tolerance_m": 0.005,
            "samples": [{ "position_m": [ox - 0.04, oy, oz], "intensity": 2000, "classification": 6 }]
        })
        .to_string();
        let (st_oot, _, b_oot) =
            http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.admin_tok), Some(&oot_scan)).await;
        assert_eq!(st_oot, StatusCode::CREATED);
        let oot_resp: serde_json::Value = serde_json::from_slice(&b_oot).unwrap();
        assert_eq!(oot_resp["matched_points"], 1);
        assert!(oot_resp["p95_deviation_mm"].as_f64().unwrap() > 15.0);
        assert_eq!(oot_resp["all_within_tolerance"], false);

        // 10. MCP tools #49-#52: Viewer allowed on #51 & #52, denied on #49 & #50, unknown-key rejected, Admin creates Scan #2 & Spool #2
        let mcp_fab = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "revcraft_list_fabrication_cut_lists", "arguments": {} }
        })
        .to_string();
        let (st_mf, _, b_mf) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_fab)).await;
        assert_eq!(st_mf, StatusCode::OK);
        let mf: serde_json::Value = serde_json::from_slice(&b_mf).unwrap();
        assert_eq!(mf["result"]["isError"], false);
        assert_eq!(mf["result"]["structuredContent"]["spool_count"], base_spools + 1);

        let mcp_ren = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "revcraft_evaluate_renovation_delta", "arguments": {} }
        })
        .to_string();
        let (_, _, b_mr) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_ren)).await;
        let mr: serde_json::Value = serde_json::from_slice(&b_mr).unwrap();
        assert_eq!(mr["result"]["isError"], false);

        let mcp_v_pc = serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "revcraft_register_point_cloud", "arguments": {
                "name": "Denied Scan", "format": "las14", "source_path": "scans/denied.las",
                "voxel_size_m": 0.25, "samples": [{ "position_m": [0.0, 0.0, 0.0], "intensity": 10, "classification": 6 }]
            } }
        })
        .to_string();
        let (_, _, b_mv1) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_v_pc)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_mv1).unwrap()["result"]["isError"], true);

        let mcp_v_sp = serde_json::json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "revcraft_create_fabrication_spool", "arguments": {
                "spool_code": "SP-DENY", "name": "Denied", "discipline": "piping", "status": "detailing",
                "material_grade": "A53", "member_element_ids": [target_id], "shop_weld_count": 1, "field_weld_count": 0, "unit_weight_kg_per_m": 10.0
            } }
        })
        .to_string();
        let (_, _, b_mv2) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_v_sp)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_mv2).unwrap()["result"]["isError"], true);

        let mcp_a_pc = serde_json::json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "revcraft_register_point_cloud", "arguments": {
                "name": "Roof LiDAR Scan", "format": "las14", "source_path": "scans/roof.las",
                "voxel_size_m": 0.5, "samples": [{ "position_m": [ox, oy, oz + 0.001], "intensity": 50000, "classification": 6 }]
            } }
        })
        .to_string();
        let (_, _, b_ma1) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&mcp_a_pc)).await;
        let ma1: serde_json::Value = serde_json::from_slice(&b_ma1).unwrap();
        assert_eq!(ma1["result"]["isError"], false, "MCP register_point_cloud failed: {ma1}");

        let mcp_a_sp = serde_json::json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "revcraft_create_fabrication_spool", "arguments": {
                "spool_code": "SP-MEP-02", "name": "Chilled Water Riser", "discipline": "piping", "status": "in_shop",
                "material_grade": "ASTM A53 Gr B", "member_element_ids": [target_id],
                "shop_weld_count": 4, "field_weld_count": 1, "unit_weight_kg_per_m": 18.5
            } }
        })
        .to_string();
        let (_, _, b_ma2) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&mcp_a_sp)).await;
        let ma2: serde_json::Value = serde_json::from_slice(&b_ma2).unwrap();
        assert_eq!(ma2["result"]["isError"], false, "MCP create_fabrication_spool failed: {ma2}");
        assert_eq!(ma2["result"]["structuredContent"]["spool_count"], base_spools + 2);

        // MCP unknown-key rejection (top-level across #49-#52 AND nested inside samples[0])
        for (idx, (tool, args)) in [
            (
                "revcraft_register_point_cloud",
                serde_json::json!({
                    "name": "Bad Key", "format": "e57", "source_path": "scans/k.e57", "voxel_size_m": 0.25,
                    "samples": [{ "position_m": [0.0, 0.0, 0.0] }], "bogus": 1
                }),
            ),
            (
                "revcraft_register_point_cloud",
                serde_json::json!({
                    "name": "Bad Nested Key", "format": "e57", "source_path": "scans/k2.e57", "voxel_size_m": 0.25,
                    "samples": [{ "position_m": [0.0, 0.0, 0.0], "extra": true }]
                }),
            ),
            (
                "revcraft_create_fabrication_spool",
                serde_json::json!({
                    "spool_code": "SP-UNK", "name": "Bad Key", "discipline": "piping", "material_grade": "A53",
                    "member_element_ids": [target_id], "unit_weight_kg_per_m": 10.0, "bogus": 1
                }),
            ),
            ("revcraft_list_fabrication_cut_lists", serde_json::json!({ "bogus": 1 })),
            ("revcraft_evaluate_renovation_delta", serde_json::json!({ "bogus": 1 })),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 100 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, resp_b) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let resp_j: serde_json::Value = serde_json::from_slice(&resp_b).unwrap();
            assert_eq!(resp_j["result"]["isError"], true, "expected unknown-key rejection for {tool} case {idx}: {resp_j}");
        }

        // 11. Workset lease conflicts (409): Architecture blocks point clouds & coord views; Structure blocks steel spools; MEP blocks piping spools
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_blk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/scan/point-clouds", Some(&s.admin_tok), Some(&scan_body)).await;
        assert_eq!(st_blk1, StatusCode::CONFLICT);
        let (st_blk2, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/coordination/views", Some(&s.admin_tok), Some(&coord_body)).await;
        assert_eq!(st_blk2, StatusCode::CONFLICT);

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", unix_now_s(), 300).unwrap();
        let steel_blk = serde_json::json!({
            "spool_code": "SP-STR-BLK", "name": "Blocked Steel", "discipline": "structural_steel",
            "status": "detailing", "material_grade": "A992", "member_element_ids": [target_id],
            "shop_weld_count": 1, "field_weld_count": 0, "unit_weight_kg_per_m": 30.0
        })
        .to_string();
        let (st_blk3, _, _) = http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&steel_blk)).await;
        assert_eq!(st_blk3, StatusCode::CONFLICT);

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", unix_now_s(), 300).unwrap();
        let mep_blk = serde_json::json!({
            "spool_code": "SP-MEP-BLK", "name": "Blocked Piping", "discipline": "piping",
            "status": "detailing", "material_grade": "A53", "member_element_ids": [target_id],
            "shop_weld_count": 1, "field_weld_count": 0, "unit_weight_kg_per_m": 15.0
        })
        .to_string();
        let (st_blk4, _, _) = http_call(s.addr, Method::POST, "/api/studio/fabrication/spools", Some(&s.admin_tok), Some(&mep_blk)).await;
        assert_eq!(st_blk4, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase24_design_options_revisions_model_audit_bulk_params_and_ifc4_e2e() {
        let s = spawn_test_studio().await;

        let (el_a, el_b, view_id, base_revs, base_sets) = {
            let w = s.state.writer.read().unwrap();
            let mut placed = w.elements.iter().filter(|e| e.placed);
            let a = placed.next().unwrap().id;
            let b = placed.next().unwrap().id;
            let vid = w.views.first().map(|v| v.id).or_else(|| w.sheets.first().map(|sh| sh.id)).unwrap();
            (a, b, vid, w.revisions.len(), w.design_option_sets.len())
        };

        // 1. Viewer RBAC denied (403) on Phase 24 authoring routes
        let opt1_body = serde_json::json!({
            "set_name": "Facade Study",
            "option_name": "Curtain Wall Scheme",
            "is_primary": true,
            "member_element_ids": [el_a]
        })
        .to_string();
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.viewer_tok), Some(&opt1_body)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);

        let rev1_body = serde_json::json!({
            "revision_number": "1",
            "number_type": "numeric",
            "date": "2026-12-26",
            "description": "Addendum 1 - Lobby Entrance",
            "issued": true,
            "issued_to": "NYC DOB",
            "issued_by": "RevCraft Arch",
            "clouds": [
                {
                    "view_or_sheet_id": view_id,
                    "boundary_xy_m": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]],
                    "mark": "RC-1",
                    "comments": "Revised vestibule door"
                }
            ]
        })
        .to_string();
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/revisions", Some(&s.viewer_tok), Some(&rev1_body)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);

        let bulk_preview = serde_json::json!({
            "parameter_name": "Mark",
            "element_ids": [el_a, el_b],
            "sequence_prefix": "W-",
            "start_index": 101,
            "pad_width": 3,
            "dry_run": true
        })
        .to_string();
        let (st_v3, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.viewer_tok), Some(&bulk_preview)).await;
        assert_eq!(st_v3, StatusCode::FORBIDDEN);

        // 2. Negative validation: bad element IDs, duplicate members, bad cloud target, constant Mark on 2 elements -> 400/409
        let bad_opt = serde_json::json!({
            "set_name": "Bad Set",
            "option_name": "Opt A",
            "is_primary": true,
            "member_element_ids": [999_999]
        })
        .to_string();
        let (st_bo, _, _) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.admin_tok), Some(&bad_opt)).await;
        assert_eq!(st_bo, StatusCode::BAD_REQUEST);

        let bad_rev = serde_json::json!({
            "revision_number": "BAD",
            "date": "2026-12-26",
            "description": "Invalid Cloud View",
            "clouds": [{ "view_or_sheet_id": 999_999, "boundary_xy_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]] }]
        })
        .to_string();
        let (st_br, _, _) = http_call(s.addr, Method::POST, "/api/studio/revisions", Some(&s.admin_tok), Some(&bad_rev)).await;
        assert_eq!(st_br, StatusCode::BAD_REQUEST);

        let dup_mark_bulk = serde_json::json!({
            "parameter_name": "Mark",
            "element_ids": [el_a, el_b],
            "value": "DUP-1",
            "dry_run": false
        })
        .to_string();
        let (st_dm, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&dup_mark_bulk)).await;
        assert_eq!(st_dm, StatusCode::CONFLICT);

        // 3. Design Options: create set + primary option, reject duplicate primary (409), add secondary option, verify visibility
        let (st_o1, _, b_o1) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.admin_tok), Some(&opt1_body)).await;
        assert_eq!(st_o1, StatusCode::CREATED, "create design option 1 failed: {}", String::from_utf8_lossy(&b_o1));
        let o1: serde_json::Value = serde_json::from_slice(&b_o1).unwrap();
        let set_id = o1["set_id"].as_u64().unwrap() as u32;
        assert_eq!(o1["set_count"], base_sets + 1);

        let dup_primary = serde_json::json!({
            "set_id": set_id,
            "option_name": "Second Primary",
            "is_primary": true
        })
        .to_string();
        let (st_dp, _, _) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.admin_tok), Some(&dup_primary)).await;
        assert_eq!(st_dp, StatusCode::CONFLICT);

        let opt2_body = serde_json::json!({
            "set_id": set_id,
            "option_name": "Precast Panels Scheme",
            "is_primary": false,
            "member_element_ids": [el_b]
        })
        .to_string();
        let (st_o2, _, b_o2) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.admin_tok), Some(&opt2_body)).await;
        assert_eq!(st_o2, StatusCode::CREATED, "create design option 2 failed: {}", String::from_utf8_lossy(&b_o2));
        let o2: serde_json::Value = serde_json::from_slice(&b_o2).unwrap();
        let opt2_id = o2["option_id"].as_u64().unwrap() as u32;

        let (st_do_get, _, b_do_get) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/design-options?set_id={set_id}&option_id={opt2_id}"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_do_get, StatusCode::OK);
        let do_get: serde_json::Value = serde_json::from_slice(&b_do_get).unwrap();
        let vis: Vec<u64> = do_get["visible_element_ids"].as_array().unwrap().iter().filter_map(|v| v.as_u64()).collect();
        assert!(vis.contains(&u64::from(el_b)));
        assert!(!vis.contains(&u64::from(el_a)));

        let (st_do_md, _, b_do_md) =
            http_call(s.addr, Method::GET, "/api/studio/design-options?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_do_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_do_md).contains("Facade Study"));

        let (st_do_404, _, _) = http_call(s.addr, Method::GET, "/api/studio/design-options?set_id=999999", Some(&s.viewer_tok), None).await;
        assert_eq!(st_do_404, StatusCode::NOT_FOUND);

        // 4. Revisions & Revision Clouds + Revision Schedule (JSON/CSV/MD)
        let (st_r1, _, b_r1) = http_call(s.addr, Method::POST, "/api/studio/revisions", Some(&s.admin_tok), Some(&rev1_body)).await;
        assert_eq!(st_r1, StatusCode::CREATED, "create revision failed: {}", String::from_utf8_lossy(&b_r1));
        let r1: serde_json::Value = serde_json::from_slice(&b_r1).unwrap();
        assert_eq!(r1["revision_count"], base_revs + 1);
        assert_eq!(r1["cloud_count"], 1);

        let (st_r_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/revisions", Some(&s.admin_tok), Some(&rev1_body)).await;
        assert_eq!(st_r_dup, StatusCode::CONFLICT);

        let (st_rs, _, b_rs) = http_call(s.addr, Method::GET, "/api/studio/schedules/revisions", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rs, StatusCode::OK);
        let rs: serde_json::Value = serde_json::from_slice(&b_rs).unwrap();
        assert_eq!(rs["revision_count"], base_revs + 1);
        assert_eq!(rs["total_clouds"], 1);

        let (st_rs_csv, _, b_rs_csv) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/revisions?format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rs_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_rs_csv).contains("Addendum 1 - Lobby Entrance"));

        let (st_rs_md, _, b_rs_md) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/revisions?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rs_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_rs_md).contains("Addendum 1 - Lobby Entrance"));

        let (st_rs_404, _, _) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/revisions?sheet_id=999999", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rs_404, StatusCode::NOT_FOUND);

        // 5. Atomic Bulk Parameter Edit: mixed-batch rollback -> dry_run preview (no undo entry) -> apply -> idempotent skip
        let mixed_bad = serde_json::json!({
            "parameter_name": "Comments",
            "element_ids": [el_a, 999_999],
            "value": "ShouldNotApply",
            "dry_run": false
        })
        .to_string();
        let (st_mb, _, _) = http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&mixed_bad)).await;
        assert_eq!(st_mb, StatusCode::BAD_REQUEST);
        let check_el_a = serde_json::json!({
            "parameter_name": "Comments",
            "element_ids": [el_a],
            "value": "ShouldNotApply",
            "dry_run": true
        })
        .to_string();
        let (_, _, b_chk) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&check_el_a)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_chk).unwrap()["applied"], 1);

        let undo_depth_before_dry = s.state.history.read().unwrap().undo_stack.len();
        let (st_bp, _, b_bp) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_preview)).await;
        assert_eq!(st_bp, StatusCode::OK);
        let bp: serde_json::Value = serde_json::from_slice(&b_bp).unwrap();
        assert_eq!(bp["dry_run"], true);
        assert_eq!(bp["applied"], 2);
        assert_eq!(s.state.history.read().unwrap().undo_stack.len(), undo_depth_before_dry);

        let bulk_apply = serde_json::json!({
            "parameter_name": "Mark",
            "element_ids": [el_a, el_b],
            "sequence_prefix": "W-",
            "start_index": 101,
            "pad_width": 3,
            "dry_run": false
        })
        .to_string();
        let (st_ba, _, b_ba) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_apply)).await;
        assert_eq!(st_ba, StatusCode::OK, "bulk apply failed: {}", String::from_utf8_lossy(&b_ba));
        let ba: serde_json::Value = serde_json::from_slice(&b_ba).unwrap();
        assert_eq!(ba["dry_run"], false);
        assert_eq!(ba["applied"], 2);
        assert_eq!(ba["skipped"], 0);

        let (st_ba2, _, b_ba2) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_apply)).await;
        assert_eq!(st_ba2, StatusCode::OK);
        let ba2: serde_json::Value = serde_json::from_slice(&b_ba2).unwrap();
        assert_eq!(ba2["applied"], 0);
        assert_eq!(ba2["skipped"], 2);

        // 6. Read-only Model Health Audit (JSON & Markdown)
        let (st_mh, _, b_mh) = http_call(s.addr, Method::GET, "/api/studio/audit/model-health", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mh, StatusCode::OK);
        let mh: serde_json::Value = serde_json::from_slice(&b_mh).unwrap();
        assert!(mh["health_score"].as_u64().unwrap() <= 100);
        assert_eq!(mh["statistics"]["revisions"], base_revs + 1);
        assert_eq!(mh["statistics"]["design_option_sets"], base_sets + 1);

        let (st_mh_md, _, b_mh_md) =
            http_call(s.addr, Method::GET, "/api/studio/audit/model-health?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mh_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_mh_md).contains("### Revit Model Health Audit"));

        // 7. Native IFC4 export includes DesignOption & ProjectRevision IFCGROUP + PropertySets
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert!(ifc_text.contains("'DesignOption'"));
        assert!(ifc_text.contains("'DesignOptionMembers'"));
        assert!(ifc_text.contains("'Pset_RevCraftDesignOption'"));
        assert!(ifc_text.contains("'ProjectRevision'"));
        assert!(ifc_text.contains("'Pset_RevCraftRevision'"));
        assert!(ifc_text.contains("'CloudCount'"));
        assert!(ifc_text.contains("'NumberType'"));

        // 8. 1-Step Undo / Redo across BulkParameterEdited, RevisionCreated, DesignOptionCreated (x2)
        // Undo 3 steps first (BulkParameterEdited, RevisionCreated, secondary DesignOption) -> set still exists with 1 primary option
        for _ in 0..3 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (_, _, b_do_mid) = http_call(s.addr, Method::GET, "/api/studio/design-options", Some(&s.viewer_tok), None).await;
        let do_mid: serde_json::Value = serde_json::from_slice(&b_do_mid).unwrap();
        assert_eq!(do_mid["set_count"], base_sets + 1);
        let (st_u4, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u4, StatusCode::OK);
        let (_, _, b_rs_u) = http_call(s.addr, Method::GET, "/api/studio/schedules/revisions", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_rs_u).unwrap()["revision_count"], base_revs);
        let (_, _, b_do_u) = http_call(s.addr, Method::GET, "/api/studio/design-options", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_do_u).unwrap()["set_count"], base_sets);
        let (_, _, b_bp_u) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_preview)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_bp_u).unwrap()["applied"], 2);

        for _ in 0..4 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (_, _, b_rs_r) = http_call(s.addr, Method::GET, "/api/studio/schedules/revisions", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_rs_r).unwrap()["revision_count"], base_revs + 1);
        let (_, _, b_bp_r) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_preview)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_bp_r).unwrap()["skipped"], 2);

        // 9. MCP tools #53-#56: Viewer allowed on #55, denied on #53/#54/#56; Admin succeeds; unknown keys rejected
        let mcp_audit = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "revcraft_audit_model_health", "arguments": {} }
        })
        .to_string();
        let (_, _, b_ma) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&mcp_audit)).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_ma).unwrap()["result"]["isError"], false);

        for (idx, (tool, args)) in [
            (
                "revcraft_create_design_option",
                serde_json::json!({ "set_name": "Roof Study", "option_name": "Flat", "is_primary": true }),
            ),
            (
                "revcraft_create_revision",
                serde_json::json!({ "revision_number": "A", "number_type": "alphanumeric", "date": "2026-12-26", "description": "Issued for Permit" }),
            ),
            (
                "revcraft_bulk_edit_parameters",
                serde_json::json!({ "parameter_name": "Comments", "element_ids": [el_a], "value": "Checked", "dry_run": false }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 10 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, bv) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&body)).await;
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bv).unwrap()["result"]["isError"], true);
            let (_, _, ba_mcp) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let ja: serde_json::Value = serde_json::from_slice(&ba_mcp).unwrap();
            assert_eq!(ja["result"]["isError"], false, "admin MCP {tool} failed: {ja}");
        }

        // Unknown-key rejection (root across #53-#56 + nested clouds[0].extra on #54)
        for (idx, (tool, args)) in [
            ("revcraft_create_design_option", serde_json::json!({ "set_name": "X", "option_name": "Y", "bogus": 1 })),
            (
                "revcraft_create_revision",
                serde_json::json!({ "revision_number": "Z", "date": "2026-12-26", "description": "D", "bogus": 1 }),
            ),
            (
                "revcraft_create_revision",
                serde_json::json!({
                    "revision_number": "Z2", "date": "2026-12-26", "description": "D",
                    "clouds": [{ "view_or_sheet_id": view_id, "boundary_xy_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]], "extra": true }]
                }),
            ),
            ("revcraft_audit_model_health", serde_json::json!({ "bogus": 1 })),
            (
                "revcraft_bulk_edit_parameters",
                serde_json::json!({ "parameter_name": "Comments", "element_ids": [el_a], "value": "Ok", "bogus": 1 }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 50 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], true, "expected unknown-key rejection for {tool} case {idx}: {rj}");
        }

        // 10. Workset lease conflict (409) when Architecture is borrowed by another editor
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", unix_now_s(), 300).unwrap();
        let (st_lk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/design-options", Some(&s.admin_tok), Some(&opt1_body)).await;
        assert_eq!(st_lk1, StatusCode::CONFLICT);
        let (st_lk2, _, _) = http_call(s.addr, Method::POST, "/api/studio/revisions", Some(&s.admin_tok), Some(&rev1_body)).await;
        assert_eq!(st_lk2, StatusCode::CONFLICT);
        let (st_lk3, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&s.admin_tok), Some(&bulk_apply)).await;
        assert_eq!(st_lk3, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase25_areas_assemblies_qto_takeoff_and_ifc4_validator_e2e() {
        let s = spawn_test_studio().await;

        let (base_areas, base_asms, level_id, el_a, el_b) = {
            let w = s.state.writer.read().unwrap();
            let lid = w.levels.first().map(|l| l.id).unwrap_or(1001);
            let placed: Vec<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
            (w.areas.len(), w.assemblies.len(), lid, placed[0], placed[1])
        };

        // 1. Viewer RBAC (403) on Editor+ Phase 25 endpoints
        let area_body = serde_json::json!({
            "scheme_name": "BOMA Rentable 2026",
            "scheme_kind": "rentable_boma",
            "level_id": level_id,
            "name": "North Office Suite",
            "number": "A-101",
            "occupancy": "business",
            "boundary_m": [[0.0, 0.0], [20.0, 0.0], [20.0, 15.0], [0.0, 15.0]]
        })
        .to_string();
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/areas", Some(&s.viewer_tok), Some(&area_body)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);

        let asm_body = serde_json::json!({
            "name": "Precast Wall Panel Assembly",
            "assembly_code": "ASM-101",
            "member_element_ids": [el_a, el_b],
            "estimated_mass_kg": 2450.0
        })
        .to_string();
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.viewer_tok), Some(&asm_body)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);

        // 2. Validation guards: bad level_id (400), bad member_element_id (400), unknown scheme_id (404)
        let bad_area = serde_json::json!({
            "scheme_name": "Bad Scheme",
            "level_id": 999_999,
            "name": "Bad",
            "number": "B-1",
            "occupancy": "business",
            "boundary_m": [[0.0, 0.0], [5.0, 0.0], [5.0, 5.0]]
        })
        .to_string();
        let (st_ba, _, _) = http_call(s.addr, Method::POST, "/api/studio/areas", Some(&s.admin_tok), Some(&bad_area)).await;
        assert_eq!(st_ba, StatusCode::BAD_REQUEST);

        let bad_asm = serde_json::json!({
            "name": "Bad Assembly",
            "assembly_code": "ASM-BAD",
            "member_element_ids": [el_a, 999_999],
            "estimated_mass_kg": 100.0
        })
        .to_string();
        let (st_basm, _, _) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.admin_tok), Some(&bad_asm)).await;
        assert_eq!(st_basm, StatusCode::BAD_REQUEST);

        let (st_a404, _, _) = http_call(s.addr, Method::GET, "/api/studio/areas?scheme_id=999999", Some(&s.viewer_tok), None).await;
        assert_eq!(st_a404, StatusCode::NOT_FOUND);

        // 3. Create Area Plan (300 m2 Business -> ceil(300 / 13.94) = 22 occupants, 1 exit) + duplicate number 409 + GET JSON/CSV/MD
        let (st_a1, _, b_a1) = http_call(s.addr, Method::POST, "/api/studio/areas", Some(&s.admin_tok), Some(&area_body)).await;
        assert_eq!(st_a1, StatusCode::CREATED, "create area failed: {}", String::from_utf8_lossy(&b_a1));
        let a1: serde_json::Value = serde_json::from_slice(&b_a1).unwrap();
        let scheme_id = a1["scheme_id"].as_u64().unwrap() as u32;
        assert_eq!(a1["area_count"], base_areas + 1);
        assert!((a1["net_area_m2"].as_f64().unwrap() - 300.0).abs() < 0.01);
        assert_eq!(a1["occupant_load"], 22);
        assert_eq!(a1["min_exits_required"], 1);

        let dup_area = serde_json::json!({
            "scheme_id": scheme_id,
            "level_id": level_id,
            "name": "Duplicate Number",
            "number": "A-101",
            "occupancy": "business",
            "boundary_m": [[0.0, 0.0], [5.0, 0.0], [5.0, 5.0]]
        })
        .to_string();
        let (st_adup, _, _) = http_call(s.addr, Method::POST, "/api/studio/areas", Some(&s.admin_tok), Some(&dup_area)).await;
        assert_eq!(st_adup, StatusCode::CONFLICT);

        for fmt in ["json", "csv", "md"] {
            let (st_g, _, b_g) =
                http_call(s.addr, Method::GET, &format!("/api/studio/areas?scheme_id={scheme_id}&format={fmt}"), Some(&s.viewer_tok), None)
                    .await;
            assert_eq!(st_g, StatusCode::OK);
            assert!(String::from_utf8_lossy(&b_g).contains("North Office Suite"));
        }

        // 4. Create Prefabrication Assembly + duplicate assembly_code 409 + GET JSON/CSV/MD
        let (st_asm1, _, b_asm1) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.admin_tok), Some(&asm_body)).await;
        assert_eq!(st_asm1, StatusCode::CREATED, "create assembly failed: {}", String::from_utf8_lossy(&b_asm1));
        let asm1: serde_json::Value = serde_json::from_slice(&b_asm1).unwrap();
        assert_eq!(asm1["assembly_count"], base_asms + 1);
        assert_eq!(asm1["member_count"], 2);

        let (st_asm_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.admin_tok), Some(&asm_body)).await;
        assert_eq!(st_asm_dup, StatusCode::CONFLICT);

        for fmt in ["json", "csv", "md"] {
            let (st_g, _, b_g) =
                http_call(s.addr, Method::GET, &format!("/api/studio/assemblies?format={fmt}"), Some(&s.viewer_tok), None).await;
            assert_eq!(st_g, StatusCode::OK);
            assert!(String::from_utf8_lossy(&b_g).contains("ASM-101"));
        }

        // 5. Built-In Quantity Takeoff (category / level / type / material + JSON/CSV/MD + exclusions + 400 guards)
        let (qto_base_counted, qto_base_unplaced, qto_base_demolished, qto_base_non_primary) = {
            let (st_q0, _, b_q0) =
                http_call(s.addr, Method::GET, "/api/studio/takeoff/quantities?group_by=category", Some(&s.viewer_tok), None).await;
            assert_eq!(st_q0, StatusCode::OK);
            let q0: serde_json::Value = serde_json::from_slice(&b_q0).unwrap();
            (
                q0["total_counted_elements"].as_u64().unwrap(),
                q0["excluded"]["unplaced"].as_u64().unwrap(),
                q0["excluded"]["demolished"].as_u64().unwrap(),
                q0["excluded"]["non_primary_design_options"].as_u64().unwrap(),
            )
        };
        {
            // Add one unplaced element, one demolished element, one non-primary design-option element,
            // plus Structural Material + Material parameters to verify clean formatting and Material precedence.
            let mut w = s.state.writer.write().unwrap();
            let base_id = 9100u32;
            let bbox = FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 1.0, 10.0] };
            w.add_element(ElementSpec { id: base_id, category: CategoryId::Wall, placed: false, bbox, refs: vec![u64::from(level_id)] });
            w.add_element(ElementSpec { id: base_id + 1, category: CategoryId::Wall, placed: true, bbox, refs: vec![u64::from(level_id)] });
            w.element_phases.push(ElementPhaseSpec { element_id: base_id + 1, created_phase_id: 1, demolished_phase_id: Some(2) });
            w.add_element(ElementSpec { id: base_id + 2, category: CategoryId::Wall, placed: true, bbox, refs: vec![u64::from(level_id)] });
            w.design_options.push(revcraft_rvt_writer::DesignOptionSpec {
                id: 9200,
                set_id: 1,
                name: "Alt Facade".to_string(),
                is_primary: false,
            });
            w.element_design_options.push(revcraft_rvt_writer::ElementDesignOptionSpec { element_id: base_id + 2, design_option_id: 9200 });
            w.add_parameter(revcraft_rvt_writer::ParameterEntry {
                element_id: el_a,
                name: "Structural Material".to_string(),
                group: revcraft_rvt_writer::ParameterGroup::MaterialsAndFinishes,
                value: revcraft_rvt_writer::ParameterValue::Text("Steel A992".to_string()),
                is_shared: false,
                shared_guid: None,
            });
            w.add_parameter(revcraft_rvt_writer::ParameterEntry {
                element_id: el_a,
                name: "Material".to_string(),
                group: revcraft_rvt_writer::ParameterGroup::MaterialsAndFinishes,
                value: revcraft_rvt_writer::ParameterValue::Text("Concrete C30".to_string()),
                is_shared: false,
                shared_guid: None,
            });
        }
        for gb in ["category", "level", "type", "material"] {
            let (st_q, _, b_q) =
                http_call(s.addr, Method::GET, &format!("/api/studio/takeoff/quantities?group_by={gb}"), Some(&s.viewer_tok), None).await;
            assert_eq!(st_q, StatusCode::OK);
            let qj: serde_json::Value = serde_json::from_slice(&b_q).unwrap();
            assert_eq!(qj["group_by"], gb);
            assert_eq!(qj["total_counted_elements"].as_u64().unwrap(), qto_base_counted);
            assert_eq!(qj["excluded"]["unplaced"].as_u64().unwrap(), qto_base_unplaced + 1);
            assert_eq!(qj["excluded"]["demolished"].as_u64().unwrap(), qto_base_demolished + 1);
            assert_eq!(qj["excluded"]["non_primary_design_options"].as_u64().unwrap(), qto_base_non_primary + 1);
            if gb == "material" {
                let groups_str = qj["groups"].to_string();
                assert!(groups_str.contains("Concrete C30"), "expected clean Material value: {groups_str}");
                assert!(!groups_str.contains("Text("), "must not Debug-format ParameterValue: {groups_str}");
            }
        }
        let (st_qcsv, _, b_qcsv) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/takeoff/quantities?group_by=category&category=Wall&format=csv",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_qcsv, StatusCode::OK);
        let qcsv_text = String::from_utf8_lossy(&b_qcsv);
        assert!(qcsv_text.starts_with("Group,Count,Length_m,Area_m2,Volume_m3\n"));
        assert!(qcsv_text.contains("Wall,"));

        let (st_qmd, _, b_qmd) =
            http_call(s.addr, Method::GET, "/api/studio/takeoff/quantities?group_by=category&format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_qmd, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_qmd).contains("### Revit Quantity Takeoff"));

        let (st_qbad_gb, _, _) =
            http_call(s.addr, Method::GET, "/api/studio/takeoff/quantities?group_by=bogus", Some(&s.viewer_tok), None).await;
        assert_eq!(st_qbad_gb, StatusCode::BAD_REQUEST);
        let (st_qbad_fmt, _, _) =
            http_call(s.addr, Method::GET, "/api/studio/takeoff/quantities?format=xml", Some(&s.viewer_tok), None).await;
        assert_eq!(st_qbad_fmt, StatusCode::BAD_REQUEST);

        // 6. Native IFC4 export tokens + Live 3-Stage Normative IFC4 Validator (JSON & MD)
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&b_ifc);
        assert!(ifc_text.contains("'Pset_RevCraftArea'"));
        assert!(ifc_text.contains("'Pset_RevCraftAssembly'"));
        assert!(ifc_text.contains("IFCELEMENTASSEMBLY("));

        let (st_val, _, b_val) = http_call(s.addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&s.viewer_tok), None).await;
        assert_eq!(st_val, StatusCode::OK);
        let vj: serde_json::Value = serde_json::from_slice(&b_val).unwrap();
        assert_eq!(vj["valid"], true, "IFC4 normative validation failed: {vj}");
        assert_eq!(vj["error_count"], 0);
        assert!(vj["entity_count"].as_u64().unwrap() > 20);

        let (st_val_md, _, b_val_md) =
            http_call(s.addr, Method::GET, "/api/studio/audit/ifc4-validation?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_val_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_val_md).contains("### IFC4 ADD2 TC1 Normative Validation"));

        // 7. 1-Step Undo / Redo across AssemblyCreated & AreaCreated
        for _ in 0..2 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (_, _, b_au) = http_call(s.addr, Method::GET, "/api/studio/areas", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_au).unwrap()["area_count"], base_areas);
        let (_, _, b_asmu) = http_call(s.addr, Method::GET, "/api/studio/assemblies", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_asmu).unwrap()["assembly_count"], base_asms);

        for _ in 0..2 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (_, _, b_ar) = http_call(s.addr, Method::GET, "/api/studio/areas", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_ar).unwrap()["area_count"], base_areas + 1);
        let (_, _, b_asmr) = http_call(s.addr, Method::GET, "/api/studio/assemblies", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_asmr).unwrap()["assembly_count"], base_asms + 1);

        // 8. MCP tools #57-#60 (60 total): Viewer allowed #59/#60, denied #57/#58; Admin succeeds; unknown keys rejected
        for (idx, (tool, args)) in [
            ("revcraft_quantity_takeoff", serde_json::json!({ "group_by": "category" })),
            ("revcraft_validate_ifc4", serde_json::json!({})),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 1 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, bv) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&body)).await;
            let jv: serde_json::Value = serde_json::from_slice(&bv).unwrap();
            assert_eq!(jv["result"]["isError"], false, "viewer MCP {tool} failed: {jv}");
        }

        for (idx, (tool, args)) in [
            (
                "revcraft_create_area_plan",
                serde_json::json!({
                    "scheme_id": scheme_id,
                    "level_id": level_id,
                    "name": "South Conference",
                    "number": "A-102",
                    "occupancy": "assembly_unconcentrated",
                    "boundary_m": [[0.0, 20.0], [10.0, 20.0], [10.0, 30.0], [0.0, 30.0]]
                }),
            ),
            (
                "revcraft_create_assembly",
                serde_json::json!({
                    "name": "Facade Module B",
                    "assembly_code": "ASM-102",
                    "member_element_ids": [el_a],
                    "estimated_mass_kg": 900.0
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 10 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, bv) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&body)).await;
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bv).unwrap()["result"]["isError"], true);
            let (_, _, ba_mcp) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let ja: serde_json::Value = serde_json::from_slice(&ba_mcp).unwrap();
            assert_eq!(ja["result"]["isError"], false, "admin MCP {tool} failed: {ja}");
        }

        for (idx, (tool, args)) in [
            (
                "revcraft_create_area_plan",
                serde_json::json!({ "scheme_name": "X", "level_id": level_id, "name": "N", "number": "1", "occupancy": "business", "boundary_m": [[0.0,0.0],[1.0,0.0],[1.0,1.0]], "bogus": 1 }),
            ),
            (
                "revcraft_create_assembly",
                serde_json::json!({ "name": "X", "assembly_code": "C", "member_element_ids": [el_a], "estimated_mass_kg": 1.0, "bogus": 1 }),
            ),
            ("revcraft_quantity_takeoff", serde_json::json!({ "bogus": 1 })),
            ("revcraft_validate_ifc4", serde_json::json!({ "bogus": 1 })),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 50 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], true, "expected unknown-key rejection for {tool}: {rj}");
        }

        // 9. Workset lease conflict (409): non-Architecture member workset ("Structure") with Architecture unlocked,
        // then Architecture locked.
        let struct_elem_id = {
            let mut w = s.state.writer.write().unwrap();
            let sid = 9300u32;
            w.add_element(ElementSpec {
                id: sid,
                category: CategoryId::StructuralColumn,
                placed: true,
                bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 10.0] },
                refs: vec![u64::from(level_id)],
            });
            sid
        };
        let struct_asm_body = serde_json::json!({
            "name": "Steel Column Assembly",
            "assembly_code": "ASM-STR-1",
            "member_element_ids": [struct_elem_id],
            "estimated_mass_kg": 1200.0
        })
        .to_string();
        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", now_ws, 300).unwrap();
        let (st_lk_str, _, _) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.admin_tok), Some(&struct_asm_body)).await;
        assert_eq!(st_lk_str, StatusCode::CONFLICT, "expected 409 when member's Structure workset is locked");
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", false, now_ws).unwrap();

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        let (st_lk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/areas", Some(&s.admin_tok), Some(&area_body)).await;
        assert_eq!(st_lk1, StatusCode::CONFLICT);
        let (st_lk2, _, _) = http_call(s.addr, Method::POST, "/api/studio/assemblies", Some(&s.admin_tok), Some(&asm_body)).await;
        assert_eq!(st_lk2, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase26_wall_layout_keynotes_steel_connections_and_ifc4_qto_e2e() {
        let s = spawn_test_studio().await;
        let level_id = {
            let w = s.state.writer.read().unwrap();
            w.levels[0].id
        };
        let view_id = {
            let mut w = s.state.writer.write().unwrap();
            if let Some(v) = w.views.first() {
                v.id
            } else {
                let vid = 9600u32;
                let _ = w.add_view(revcraft_rvt_writer::ViewSpec {
                    id: vid,
                    name: "Level 1 Keynote Plan".to_string(),
                    kind: revcraft_rvt_writer::ViewKind::FloorPlan,
                    level_id: Some(level_id),
                    scale: 100,
                    discipline: revcraft_rvt_writer::ViewDiscipline::Architectural,
                    phase_id: None,
                    crop_box_m: None,
                });
                vid
            }
        };
        let (col_id, beam_id) = {
            let mut w = s.state.writer.write().unwrap();
            let cid = 9610u32;
            let bid = 9611u32;
            let sid = 9612u32;
            w.add_element(ElementSpec {
                id: cid,
                category: CategoryId::StructuralColumn,
                placed: true,
                bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.0, 1.0, 12.0] },
                refs: vec![u64::from(level_id)],
            });
            w.add_element(ElementSpec {
                id: bid,
                category: CategoryId::Beam,
                placed: true,
                bbox: FeetBox { min: [1.0, 0.0, 11.0], max: [15.0, 1.0, 12.0] },
                refs: vec![u64::from(level_id)],
            });
            w.add_element(ElementSpec {
                id: sid,
                category: CategoryId::Floor,
                placed: true,
                bbox: FeetBox { min: [0.0, 0.0, -0.5], max: [20.0, 15.0, 0.0] },
                refs: vec![u64::from(level_id)],
            });
            (cid, bid)
        };

        let layout_dry_body = serde_json::json!({
            "level_id": level_id,
            "height_m": 3.0,
            "thickness_m": 0.2,
            "dry_run": true,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [6.0, 0.0], "name": "South Wall" },
                { "start_m": [6.0, 0.0], "end_m": [6.0, 4.0], "name": "East Wall" },
                { "start_m": [6.0, 4.0], "end_m": [0.0, 4.0], "name": "North Wall" },
                { "start_m": [0.0, 4.0], "end_m": [0.0, 0.0], "name": "West Wall" }
            ]
        })
        .to_string();

        let layout_live_body = serde_json::json!({
            "level_id": level_id,
            "height_m": 3.0,
            "thickness_m": 0.2,
            "dry_run": false,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [6.0, 0.0], "name": "South Wall" },
                { "start_m": [6.0, 0.0], "end_m": [6.0, 4.0], "name": "East Wall" },
                { "start_m": [6.0, 4.0], "end_m": [0.0, 4.0], "name": "North Wall" },
                { "start_m": [0.0, 4.0], "end_m": [0.0, 0.0], "name": "West Wall" }
            ]
        })
        .to_string();

        let keynote_body = serde_json::json!({
            "key": "09 29 00",
            "text": "Gypsum Board Partition, 5/8 in Type X",
            "view_id": view_id,
            "leader_x_m": 3.0,
            "leader_y_m": 0.2
        })
        .to_string();

        let conn_body = serde_json::json!({
            "name": "W14x90 to W18x50 Shear Tab",
            "kind": "ShearTab",
            "primary_member_id": col_id,
            "secondary_member_id": beam_id,
            "bolt_grade": "A325",
            "bolt_count": 4,
            "bolt_diameter_mm": 19.05,
            "plate_thickness_mm": 12.7,
            "design_shear_kn": 120.0,
            "design_tension_kn": 40.0
        })
        .to_string();

        // 1. RBAC: Viewer gets 403 on all Phase 26 mutating endpoints
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/walls/layout", Some(&s.viewer_tok), Some(&layout_live_body)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/keynotes", Some(&s.viewer_tok), Some(&keynote_body)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);
        let (st_v3, _, _) = http_call(s.addr, Method::POST, "/api/studio/connections/steel", Some(&s.viewer_tok), Some(&conn_body)).await;
        assert_eq!(st_v3, StatusCode::FORBIDDEN);

        // 2. Multi-Wall Layout Generator: dry_run preview -> live 1-call creation
        let before_elem_count = s.state.writer.read().unwrap().elements.len();
        let (st_dry, _, dry_bytes) =
            http_call(s.addr, Method::POST, "/api/studio/walls/layout", Some(&s.admin_tok), Some(&layout_dry_body)).await;
        assert_eq!(st_dry, StatusCode::OK, "dry_run failed: {}", String::from_utf8_lossy(&dry_bytes));
        let dry_j: serde_json::Value = serde_json::from_slice(&dry_bytes).unwrap();
        assert_eq!(dry_j["dry_run"], true);
        assert_eq!(dry_j["closed_loop"], true);
        assert_eq!(dry_j["segment_count"], 4);
        assert!((dry_j["total_length_m"].as_f64().unwrap() - 20.0).abs() < 1e-6);
        assert_eq!(dry_j["created_wall_ids"].as_array().unwrap().len(), 0);
        assert_eq!(s.state.writer.read().unwrap().elements.len(), before_elem_count, "dry_run must not mutate elements");

        let (st_wl, _, wl_bytes) =
            http_call(s.addr, Method::POST, "/api/studio/walls/layout", Some(&s.admin_tok), Some(&layout_live_body)).await;
        assert_eq!(st_wl, StatusCode::CREATED, "wall layout failed: {}", String::from_utf8_lossy(&wl_bytes));
        let wl_j: serde_json::Value = serde_json::from_slice(&wl_bytes).unwrap();
        let wall_ids: Vec<u32> = wl_j["created_wall_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        assert_eq!(wall_ids.len(), 4);
        assert_eq!(wl_j["closed_loop"], true);
        assert_eq!(s.state.writer.read().unwrap().elements.len(), before_elem_count + 4);

        // 3. Keynotes & CSI Spec Legend: POST + GET (JSON / CSV / MD)
        let keynote_with_host = serde_json::json!({
            "key": "09 29 00",
            "text": "Gypsum Board Partition, 5/8 in Type X",
            "view_id": view_id,
            "host_element_id": wall_ids[0],
            "leader_x_m": 3.0,
            "leader_y_m": 0.2
        })
        .to_string();
        let (st_kn, _, kn_bytes) =
            http_call(s.addr, Method::POST, "/api/studio/keynotes", Some(&s.admin_tok), Some(&keynote_with_host)).await;
        assert_eq!(st_kn, StatusCode::CREATED, "keynote failed: {}", String::from_utf8_lossy(&kn_bytes));
        let kn_j: serde_json::Value = serde_json::from_slice(&kn_bytes).unwrap();
        assert_eq!(kn_j["entry"]["key"], "09 29 00");
        assert_eq!(kn_j["tag"]["view_id"], view_id);

        let (st_kn_g, _, kn_gb) = http_call(s.addr, Method::GET, "/api/studio/keynotes", Some(&s.viewer_tok), None).await;
        assert_eq!(st_kn_g, StatusCode::OK);
        let kn_gj: serde_json::Value = serde_json::from_slice(&kn_gb).unwrap();
        assert_eq!(kn_gj["entry_count"], 1);
        assert_eq!(kn_gj["tag_count"], 1);
        let (st_kn_csv, _, kn_csv) = http_call(s.addr, Method::GET, "/api/studio/keynotes?format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_kn_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&kn_csv).contains("09 29 00"));
        let (st_kn_md, _, kn_md) = http_call(s.addr, Method::GET, "/api/studio/keynotes?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_kn_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&kn_md).contains("Gypsum Board Partition"));

        // 4. Structural Steel Connections & AISC 360-22 J3.7: POST + GET (JSON / CSV / MD)
        let (st_sc, _, sc_bytes) =
            http_call(s.addr, Method::POST, "/api/studio/connections/steel", Some(&s.admin_tok), Some(&conn_body)).await;
        assert_eq!(st_sc, StatusCode::CREATED, "steel conn failed: {}", String::from_utf8_lossy(&sc_bytes));
        let sc_j: serde_json::Value = serde_json::from_slice(&sc_bytes).unwrap();
        assert_eq!(sc_j["connection"]["kind"], "ShearTab");
        assert_eq!(sc_j["connection"]["passes_aisc_j37"], true);
        assert!(sc_j["connection"]["phi_rn_shear_kn"].as_f64().unwrap() > 120.0);
        assert!(sc_j["connection"]["phi_rn_tension_kn"].as_f64().unwrap() > 40.0);

        let (st_sc_g, _, sc_gb) = http_call(s.addr, Method::GET, "/api/studio/connections/steel", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc_g, StatusCode::OK);
        let sc_gj: serde_json::Value = serde_json::from_slice(&sc_gb).unwrap();
        assert_eq!(sc_gj["connection_count"], 1);
        let (st_sc_csv, _, sc_csv) =
            http_call(s.addr, Method::GET, "/api/studio/connections/steel?format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&sc_csv).contains("ShearTab"));
        let (st_sc_md, _, sc_md) =
            http_call(s.addr, Method::GET, "/api/studio/connections/steel?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sc_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&sc_md).contains("W14x90 to W18x50 Shear Tab"));

        // 5. Native IFC4 ADD2 TC1 Qto_*BaseQuantities + 3-Stage IFC4 Validator
        let (st_ifc, _, ifc_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&ifc_bytes);
        assert!(ifc_text.contains("IFCELEMENTQUANTITY"), "missing IFCELEMENTQUANTITY in IFC4 export");
        assert!(ifc_text.contains("Qto_WallBaseQuantities"), "missing Qto_WallBaseQuantities");
        assert!(ifc_text.contains("Qto_SlabBaseQuantities"), "missing Qto_SlabBaseQuantities");
        assert!(ifc_text.contains("Qto_ColumnBaseQuantities"), "missing Qto_ColumnBaseQuantities");
        assert!(ifc_text.contains("Qto_BeamBaseQuantities"), "missing Qto_BeamBaseQuantities");
        assert!(ifc_text.contains("IFCQUANTITYLENGTH"));
        assert!(ifc_text.contains("IFCQUANTITYAREA"));
        assert!(ifc_text.contains("IFCQUANTITYVOLUME"));

        let (st_val, _, val_bytes) = http_call(s.addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&s.viewer_tok), None).await;
        assert_eq!(st_val, StatusCode::OK);
        let val_j: serde_json::Value = serde_json::from_slice(&val_bytes).unwrap();
        assert_eq!(val_j["valid"], true, "IFC4 validation failed with QTO: {val_j}");
        assert_eq!(val_j["error_count"], 0);
        assert!(val_j["stages"][2]["checks_run"].as_u64().unwrap() >= 5, "Stage 3 must include QTO check");

        // 6. 1-Step Undo / Redo across SteelConnectionCreated, KeynoteCreated, WallLayoutCreated
        let (st_u1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u1, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().structural_connections.len(), 0);

        let (st_u2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().keynote_tags.len(), 0);
        assert_eq!(s.state.writer.read().unwrap().keynote_entries.len(), 0);

        let (st_u3, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u3, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().elements.len(), before_elem_count);

        for _ in 0..3 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        assert_eq!(s.state.writer.read().unwrap().elements.len(), before_elem_count + 4);
        assert_eq!(s.state.writer.read().unwrap().keynote_tags.len(), 1);
        assert_eq!(s.state.writer.read().unwrap().structural_connections.len(), 1);

        // 7. MCP tools #61-#64 (64 total) + strict unknown-key rejection
        let list_req = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string();
        let (st_ml, _, ml_bytes) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_req)).await;
        assert_eq!(st_ml, StatusCode::OK);
        let ml_j: serde_json::Value = serde_json::from_slice(&ml_bytes).unwrap();
        let tools = ml_j["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 64);

        for (idx, (tool, args)) in [
            ("revcraft_create_wall_layout", serde_json::json!({ "bogus": 1 })),
            ("revcraft_create_keynote_tag", serde_json::json!({ "bogus": 1 })),
            ("revcraft_create_steel_connection", serde_json::json!({ "bogus": 1 })),
            ("revcraft_list_steel_connections", serde_json::json!({ "bogus": 1 })),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 60 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], true, "expected unknown-key rejection for {tool}: {rj}");
        }

        // 7b. Live MCP tools/call happy-path execution for #61-#64
        for (idx, (tool, args)) in [
            (
                "revcraft_create_wall_layout",
                serde_json::json!({
                    "level_id": level_id,
                    "dry_run": true,
                    "segments": [{ "start_m": [0.0, 0.0], "end_m": [3.0, 0.0], "name": "MCP Preview Wall" }]
                }),
            ),
            (
                "revcraft_create_keynote_tag",
                serde_json::json!({
                    "key": "09 29 00",
                    "text": "Gypsum Board Partition, 5/8 in Type X",
                    "view_id": view_id,
                    "leader_x_m": 4.0,
                    "leader_y_m": 1.0
                }),
            ),
            (
                "revcraft_create_steel_connection",
                serde_json::json!({
                    "name": "MCP Moment Plate",
                    "kind": "MomentEndPlate",
                    "primary_member_id": col_id,
                    "secondary_member_id": beam_id,
                    "bolt_count": 6,
                    "design_shear_kn": 80.0,
                    "design_tension_kn": 40.0
                }),
            ),
            ("revcraft_list_steel_connections", serde_json::json!({})),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 70 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st_ok, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            assert_eq!(st_ok, StatusCode::OK);
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], false, "MCP happy-path failed for {tool}: {rj}");
        }
        // Verify duplicate-key reuse (entry_created=false) & keynote ?view_id filter + Undo preserves shared entry
        let (st_kf1, _, kf1_b) =
            http_call(s.addr, Method::GET, &format!("/api/studio/keynotes?view_id={view_id}"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_kf1, StatusCode::OK);
        let kf1_j: serde_json::Value = serde_json::from_slice(&kf1_b).unwrap();
        assert_eq!(kf1_j["entry_count"], 1);
        assert_eq!(kf1_j["tag_count"], 2);
        let (st_kf0, _, kf0_b) = http_call(s.addr, Method::GET, "/api/studio/keynotes?view_id=999999", Some(&s.viewer_tok), None).await;
        assert_eq!(st_kf0, StatusCode::OK);
        let kf0_j: serde_json::Value = serde_json::from_slice(&kf0_b).unwrap();
        assert_eq!(kf0_j["tag_count"], 0);
        // Undo the MCP steel connection, then Undo the duplicate keynote tag -> shared entry must remain!
        let (st_um1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_um1, StatusCode::OK);
        let (st_um2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_um2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().keynote_tags.len(), 1);
        assert_eq!(s.state.writer.read().unwrap().keynote_entries.len(), 1, "shared keynote entry must persist after undoing second tag");

        // 7c. 400 Bad Request negative/boundary validation tests across all 3 Phase 26 endpoints
        let too_many_segs: Vec<serde_json::Value> =
            (0..65).map(|i| serde_json::json!({ "start_m": [f64::from(i), 0.0], "end_m": [f64::from(i) + 1.0, 0.0] })).collect();
        for (path, bad_body) in [
            ("/api/studio/walls/layout", serde_json::json!({ "segments": [] })),
            ("/api/studio/walls/layout", serde_json::json!({ "segments": too_many_segs })),
            ("/api/studio/walls/layout", serde_json::json!({ "segments": [{ "start_m": [1.0, 1.0], "end_m": [1.0, 1.0] }] })),
            ("/api/studio/walls/layout", serde_json::json!({ "segments": [{ "start_m": [20000.0, 0.0], "end_m": [20005.0, 0.0] }] })),
            (
                "/api/studio/keynotes",
                serde_json::json!({ "key": "09 29 00", "text": "Dup parent", "parent_key": "09 29 00", "view_id": view_id, "leader_x_m": 1.0, "leader_y_m": 1.0 }),
            ),
            (
                "/api/studio/keynotes",
                serde_json::json!({ "key": "09 29 01", "text": "Partial leader", "view_id": view_id, "leader_x_m": 1.0, "leader_y_m": 1.0, "leader_end_x_m": 2.0 }),
            ),
            (
                "/api/studio/connections/steel",
                serde_json::json!({ "name": "Self Conn", "kind": "ShearTab", "primary_member_id": col_id, "secondary_member_id": col_id, "bolt_count": 4 }),
            ),
            (
                "/api/studio/connections/steel",
                serde_json::json!({ "name": "Unknown Member", "kind": "ShearTab", "primary_member_id": 999999, "bolt_count": 4 }),
            ),
            (
                "/api/studio/connections/steel",
                serde_json::json!({ "name": "Zero Bolts", "kind": "ShearTab", "primary_member_id": col_id, "bolt_count": 0 }),
            ),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(&bad_body.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 on {path} for {bad_body}");
        }

        // 8. Workset lease conflict (409) on Architecture & Structure (including structural walls & non-Arch keynote host)
        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        let (st_lk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/walls/layout", Some(&s.admin_tok), Some(&layout_live_body)).await;
        assert_eq!(st_lk1, StatusCode::CONFLICT);
        let (st_lk2, _, _) = http_call(s.addr, Method::POST, "/api/studio/keynotes", Some(&s.admin_tok), Some(&keynote_body)).await;
        assert_eq!(st_lk2, StatusCode::CONFLICT);
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", false, now_ws).unwrap();

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", now_ws, 300).unwrap();
        let (st_lk3, _, _) = http_call(s.addr, Method::POST, "/api/studio/connections/steel", Some(&s.admin_tok), Some(&conn_body)).await;
        assert_eq!(st_lk3, StatusCode::CONFLICT);
        let struct_layout_body = serde_json::json!({
            "level_id": level_id,
            "structural": true,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [4.0, 0.0], "name": "Shear Wall" }]
        })
        .to_string();
        let (st_lk4, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/walls/layout", Some(&s.admin_tok), Some(&struct_layout_body)).await;
        assert_eq!(st_lk4, StatusCode::CONFLICT, "structural wall layout must enforce Structure workset lock");
        let struct_keynote_body = serde_json::json!({
            "key": "05 12 00",
            "text": "Structural Steel Framing",
            "view_id": view_id,
            "host_element_id": col_id,
            "leader_x_m": 0.5,
            "leader_y_m": 0.5
        })
        .to_string();
        let (st_lk5, _, _) = http_call(s.addr, Method::POST, "/api/studio/keynotes", Some(&s.admin_tok), Some(&struct_keynote_body)).await;
        assert_eq!(st_lk5, StatusCode::CONFLICT, "keynote hosted on StructuralColumn must enforce Structure workset lock");
    }

    #[tokio::test]
    async fn studio_phase27_custom_schedules_view_templates_shared_coords_links_and_ifc4_crs_e2e() {
        let s = spawn_test_studio().await;
        let view_id = {
            let mut w = s.state.writer.write().unwrap();
            if let Some(v) = w.views.first() {
                v.id
            } else {
                let lid = w.levels[0].id;
                let vid = 9700u32;
                let _ = w.add_view(revcraft_rvt_writer::ViewSpec {
                    id: vid,
                    name: "Level 1 Plan".to_string(),
                    kind: revcraft_rvt_writer::ViewKind::FloorPlan,
                    level_id: Some(lid),
                    scale: 100,
                    discipline: revcraft_rvt_writer::ViewDiscipline::Architectural,
                    phase_id: None,
                    crop_box_m: None,
                });
                vid
            }
        };

        let sched_body = serde_json::json!({
            "name": "Wall Takeoff Schedule",
            "category": "Wall",
            "itemize_every_instance": true,
            "show_grand_totals": true,
            "fields": [
                { "key": "ElementId", "heading": "ID", "aggregate": "Count" },
                { "key": "Level", "heading": "Level" },
                { "key": "Area_m2", "heading": "Area (m2)", "aggregate": "Sum" }
            ],
            "sort_by": [{ "field_key": "ElementId", "ascending": true }]
        })
        .to_string();

        let vt_body = serde_json::json!({
            "name": "Arch Floor Plan 1:100",
            "scale": 100,
            "detail_level": "Fine",
            "visual_style": "HiddenLine",
            "hidden_categories": ["Furniture", "GenericModel"],
            "applied_view_ids": [view_id]
        })
        .to_string();

        let coords_body = serde_json::json!({
            "site_name": "Brooklyn Navy Yard Tower",
            "project_base_point_m": [0.0, 0.0, 0.0],
            "survey_point_m": [10.0, 20.0, 0.0],
            "shared_origin_easting_m": 586420.5,
            "shared_origin_northing_m": 4506180.25,
            "shared_origin_elevation_m": 4.2,
            "angle_to_true_north_deg": 15.0,
            "crs_epsg": 32618
        })
        .to_string();

        let link_body = serde_json::json!({
            "name": "Structural Core Link",
            "relative_path": "links/struct-core.rvt",
            "positioning": "BySharedCoordinates",
            "origin_m": [0.0, 0.0, 0.0],
            "yaw_deg": 0.0,
            "local_bounds_m": [0.0, 0.0, 0.0, 20.0, 15.0, 12.0],
            "pinned": true,
            "room_bounding": true
        })
        .to_string();

        // 1. RBAC: Viewer gets 403 on all Phase 27 mutating endpoints
        let (st_v1, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedules/custom", Some(&s.viewer_tok), Some(&sched_body)).await;
        assert_eq!(st_v1, StatusCode::FORBIDDEN);
        let (st_v2, _, _) = http_call(s.addr, Method::POST, "/api/studio/view-templates", Some(&s.viewer_tok), Some(&vt_body)).await;
        assert_eq!(st_v2, StatusCode::FORBIDDEN);
        let (st_v3, _, _) = http_call(s.addr, Method::PUT, "/api/studio/coordinates", Some(&s.viewer_tok), Some(&coords_body)).await;
        assert_eq!(st_v3, StatusCode::FORBIDDEN);
        let (st_v4, _, _) = http_call(s.addr, Method::POST, "/api/studio/links", Some(&s.viewer_tok), Some(&link_body)).await;
        assert_eq!(st_v4, StatusCode::FORBIDDEN);

        // 2. Custom BIM Schedule (revit-schedule-export skill): POST + GET (JSON / CSV / MD)
        let (st_sc, _, sc_b) = http_call(s.addr, Method::POST, "/api/studio/schedules/custom", Some(&s.admin_tok), Some(&sched_body)).await;
        assert_eq!(st_sc, StatusCode::CREATED, "custom schedule failed: {}", String::from_utf8_lossy(&sc_b));
        let sc_j: serde_json::Value = serde_json::from_slice(&sc_b).unwrap();
        let sched_id = sc_j["schedule_id"].as_u64().unwrap() as u32;
        assert!(sc_j["matched_element_count"].as_u64().unwrap() >= 1);
        assert_eq!(sc_j["headers"].as_array().unwrap().len(), 3);

        let (st_sc_g, _, sc_gb) =
            http_call(s.addr, Method::GET, &format!("/api/studio/schedules/custom?schedule_id={sched_id}"), Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st_sc_g, StatusCode::OK);
        let sc_gj: serde_json::Value = serde_json::from_slice(&sc_gb).unwrap();
        assert_eq!(sc_gj["schedule_count"], 1);
        let (st_sc_csv, _, sc_csv) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/schedules/custom?schedule_id={sched_id}&format=csv"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_sc_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&sc_csv).contains("Area (m2)"));
        let (st_sc_md, _, sc_md) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/schedules/custom?schedule_id={sched_id}&format=md"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_sc_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&sc_md).contains("Wall Takeoff Schedule"));

        // 3. View Templates: POST + GET (JSON / MD)
        let (st_vt, _, vt_b) = http_call(s.addr, Method::POST, "/api/studio/view-templates", Some(&s.admin_tok), Some(&vt_body)).await;
        assert_eq!(st_vt, StatusCode::CREATED, "view template failed: {}", String::from_utf8_lossy(&vt_b));
        let vt_j: serde_json::Value = serde_json::from_slice(&vt_b).unwrap();
        assert_eq!(vt_j["template"]["scale"], 100);
        assert_eq!(vt_j["template"]["detail_level"], "Fine");
        let (st_vt_g, _, vt_gb) = http_call(s.addr, Method::GET, "/api/studio/view-templates?format=md", Some(&s.viewer_tok), None).await;
        assert_eq!(st_vt_g, StatusCode::OK);
        assert!(String::from_utf8_lossy(&vt_gb).contains("Arch Floor Plan 1:100"));

        // 4. Shared Coordinates + Linked Model: PUT/GET /coordinates + POST/GET /links
        let (st_co, _, co_b) = http_call(s.addr, Method::PUT, "/api/studio/coordinates", Some(&s.admin_tok), Some(&coords_body)).await;
        assert_eq!(st_co, StatusCode::OK, "coords failed: {}", String::from_utf8_lossy(&co_b));
        let co_j: serde_json::Value = serde_json::from_slice(&co_b).unwrap();
        assert_eq!(co_j["coordinates"]["crs_epsg"], 32618);
        assert_eq!(co_j["coordinates"]["site_name"], "Brooklyn Navy Yard Tower");

        let (st_co_g, _, co_gb) = http_call(s.addr, Method::GET, "/api/studio/coordinates", Some(&s.viewer_tok), None).await;
        assert_eq!(st_co_g, StatusCode::OK);
        let co_gj: serde_json::Value = serde_json::from_slice(&co_gb).unwrap();
        assert_eq!(co_gj["configured"], true);

        let (st_ln, _, ln_b) = http_call(s.addr, Method::POST, "/api/studio/links", Some(&s.admin_tok), Some(&link_body)).await;
        assert_eq!(st_ln, StatusCode::CREATED, "link failed: {}", String::from_utf8_lossy(&ln_b));
        let (st_ln_g, _, ln_gb) = http_call(s.addr, Method::GET, "/api/studio/links", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ln_g, StatusCode::OK);
        let ln_gj: serde_json::Value = serde_json::from_slice(&ln_gb).unwrap();
        assert_eq!(ln_gj["link_count"], 1);

        // 5. Native IFC4 ADD2 TC1 Georeferencing (IFCPROJECTEDCRS + IFCMAPCONVERSION) + 3-Stage Validator
        let (st_ifc, _, ifc_b) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ifc, StatusCode::OK);
        let ifc_text = String::from_utf8_lossy(&ifc_b);
        assert!(ifc_text.contains("IFCPROJECTEDCRS('EPSG:32618'"), "missing IFCPROJECTEDCRS in IFC4 export");
        assert!(ifc_text.contains("IFCMAPCONVERSION("), "missing IFCMAPCONVERSION in IFC4 export");
        let a15 = 15.0_f64.to_radians();
        let expected_tn = format!("IFCDIRECTION(({:.6},{:.6}))", a15.sin(), a15.cos());
        assert!(ifc_text.contains(&expected_tn), "expected TrueNorth {expected_tn} in IFC4 export");

        let (st_val, _, val_b) = http_call(s.addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&s.viewer_tok), None).await;
        assert_eq!(st_val, StatusCode::OK);
        let val_j: serde_json::Value = serde_json::from_slice(&val_b).unwrap();
        assert_eq!(val_j["valid"], true, "IFC4 validation failed with CRS/MapConversion: {val_j}");
        assert_eq!(val_j["error_count"], 0);

        // 5b. Shared Coordinates overwrite (Some(prior) -> Undo -> Redo) + preserved IDs + LOCAL CRS fallback
        let orig_pbp_id = co_j["coordinates"]["project_base_point_id"].as_u64().unwrap();
        let orig_sp_id = co_j["coordinates"]["survey_point_id"].as_u64().unwrap();
        let coords_local = serde_json::json!({
            "site_name": "Local Survey Site",
            "survey_point_m": [10.0, 20.0, 1.0],
            "shared_origin_easting_m": 1000.0,
            "shared_origin_northing_m": 2000.0,
            "shared_origin_elevation_m": 5.0,
            "angle_to_true_north_deg": 0.0
        })
        .to_string();
        let (st_co2, _, co2_b) = http_call(s.addr, Method::PUT, "/api/studio/coordinates", Some(&s.admin_tok), Some(&coords_local)).await;
        assert_eq!(st_co2, StatusCode::OK);
        let co2_j: serde_json::Value = serde_json::from_slice(&co2_b).unwrap();
        assert_eq!(co2_j["coordinates"]["project_base_point_id"], orig_pbp_id);
        assert_eq!(co2_j["coordinates"]["survey_point_id"], orig_sp_id);
        let (_, _, ifc_loc_b) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let ifc_loc = String::from_utf8_lossy(&ifc_loc_b);
        assert!(ifc_loc.contains("IFCPROJECTEDCRS('LOCAL'"), "expected LOCAL CRS fallback: {ifc_loc}");
        assert!(ifc_loc.contains("990.0000,1980.0000,4.0000"), "expected survey_point-adjusted IFCMAPCONVERSION origin");
        let (st_u_co, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_co, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().project_coordinates.as_ref().unwrap().site_name, "Brooklyn Navy Yard Tower");
        let (st_r_co, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_r_co, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().project_coordinates.as_ref().unwrap().site_name, "Local Survey Site");
        // Undo the overwrite so the 4-step undo/redo below starts from the original 4 commands
        let (st_u_co2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_co2, StatusCode::OK);

        // 6. 1-Step Undo / Redo across LinkCreated, CoordinatesUpdated, ViewTemplateCreated, CustomScheduleCreated
        for _ in 0..4 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        assert_eq!(s.state.writer.read().unwrap().rvt_links.len(), 0);
        assert!(s.state.writer.read().unwrap().project_coordinates.is_none());
        assert_eq!(s.state.writer.read().unwrap().view_templates.len(), 0);
        assert_eq!(s.state.writer.read().unwrap().schedules.len(), 0);

        for _ in 0..4 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        assert_eq!(s.state.writer.read().unwrap().rvt_links.len(), 1);
        assert!(s.state.writer.read().unwrap().project_coordinates.is_some());
        assert_eq!(s.state.writer.read().unwrap().view_templates.len(), 1);
        assert_eq!(s.state.writer.read().unwrap().schedules.len(), 1);

        // 7. MCP tools #65-#68 (68 total) + unknown-key rejection + live happy-path calls
        let list_req = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string();
        let (st_ml, _, ml_b) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_req)).await;
        assert_eq!(st_ml, StatusCode::OK);
        let ml_j: serde_json::Value = serde_json::from_slice(&ml_b).unwrap();
        assert_eq!(ml_j["result"]["tools"].as_array().unwrap().len(), 128);

        for (idx, tool) in [
            "revcraft_create_custom_schedule",
            "revcraft_export_custom_schedule",
            "revcraft_create_view_template",
            "revcraft_configure_shared_coordinates",
        ]
        .into_iter()
        .enumerate()
        {
            let bad = serde_json::json!({
                "jsonrpc": "2.0", "id": 80 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": { "bogus": 1 } }
            })
            .to_string();
            let (_, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&bad)).await;
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], true, "expected unknown-key rejection for {tool}: {rj}");
        }

        for (idx, (tool, args)) in [
            (
                "revcraft_create_custom_schedule",
                serde_json::json!({
                    "name": "MCP Floor Schedule",
                    "category": "Floor",
                    "fields": [{ "key": "ElementId", "heading": "ID", "aggregate": "Count" }]
                }),
            ),
            ("revcraft_export_custom_schedule", serde_json::json!({ "schedule_id": sched_id, "format": "csv" })),
            (
                "revcraft_create_view_template",
                serde_json::json!({ "name": "MCP Plan 1:50", "scale": 50, "detail_level": "Medium", "visual_style": "Shaded" }),
            ),
            (
                "revcraft_configure_shared_coordinates",
                serde_json::json!({
                    "site_name": "MCP Site",
                    "shared_origin_easting_m": 500000.0,
                    "shared_origin_northing_m": 4500000.0,
                    "shared_origin_elevation_m": 10.0,
                    "angle_to_true_north_deg": 5.0,
                    "crs_epsg": 32618
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 90 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st_ok, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&body)).await;
            assert_eq!(st_ok, StatusCode::OK);
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], false, "MCP happy-path failed for {tool}: {rj}");
        }

        // 7b. MCP RBAC (viewer rejected on mutating #65/#67/#68, allowed on #66), json/md export, and unknown schedule_id 404
        for (idx, (tool, args)) in [
            (
                "revcraft_create_custom_schedule",
                serde_json::json!({ "name": "Viewer Fail", "category": "Wall", "fields": [{ "key": "ElementId" }] }),
            ),
            (
                "revcraft_create_view_template",
                serde_json::json!({ "name": "Viewer Fail", "scale": 100, "detail_level": "Fine", "visual_style": "Shaded" }),
            ),
            ("revcraft_configure_shared_coordinates", serde_json::json!({ "site_name": "Viewer Fail" })),
        ]
        .into_iter()
        .enumerate()
        {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 95 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (_, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&body)).await;
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], true, "viewer should be rejected on {tool}: {rj}");
        }
        for (idx, fmt) in ["json", "md"].into_iter().enumerate() {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 100 + idx, "method": "tools/call",
                "params": { "name": "revcraft_export_custom_schedule", "arguments": { "schedule_id": sched_id, "format": fmt } }
            })
            .to_string();
            let (st_v, _, rb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&body)).await;
            assert_eq!(st_v, StatusCode::OK);
            let rj: serde_json::Value = serde_json::from_slice(&rb).unwrap();
            assert_eq!(rj["result"]["isError"], false, "viewer export {fmt} failed: {rj}");
        }
        let missing_sched_mcp = serde_json::json!({
            "jsonrpc": "2.0", "id": 105, "method": "tools/call",
            "params": { "name": "revcraft_export_custom_schedule", "arguments": { "schedule_id": 999999, "format": "csv" } }
        })
        .to_string();
        let (_, _, rb_nf) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&missing_sched_mcp)).await;
        let rj_nf: serde_json::Value = serde_json::from_slice(&rb_nf).unwrap();
        assert_eq!(rj_nf["result"]["isError"], true);
        assert_eq!(rj_nf["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

        // 8. Negative 400/404 validation + path traversal rejection + Architecture workset lock 409
        let (st_nf, _, _) =
            http_call(s.addr, Method::GET, "/api/studio/schedules/custom?schedule_id=999999&format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_nf, StatusCode::NOT_FOUND);
        let (st_no_sid, _, _) = http_call(s.addr, Method::GET, "/api/studio/schedules/custom?format=csv", Some(&s.viewer_tok), None).await;
        assert_eq!(st_no_sid, StatusCode::BAD_REQUEST);
        let (st_xml, _, _) = http_call(
            s.addr,
            Method::GET,
            &format!("/api/studio/schedules/custom?schedule_id={sched_id}&format=xml"),
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_xml, StatusCode::BAD_REQUEST);

        for (method, path, bad_body) in [
            (Method::POST, "/api/studio/schedules/custom", serde_json::json!({ "name": "Empty", "category": "Wall", "fields": [] })),
            (
                Method::POST,
                "/api/studio/schedules/custom",
                serde_json::json!({ "name": "Bad Phase", "category": "Wall", "fields": [{ "key": "ElementId" }], "phase_id": 999999 }),
            ),
            (
                Method::POST,
                "/api/studio/schedules/custom",
                serde_json::json!({ "name": "Bad Width", "category": "Wall", "fields": [{ "key": "ElementId", "column_width_mm": 1.0 }] }),
            ),
            (
                Method::POST,
                "/api/studio/view-templates",
                serde_json::json!({ "name": "Bad Scale", "scale": 0, "detail_level": "Fine", "visual_style": "HiddenLine" }),
            ),
            (
                Method::POST,
                "/api/studio/view-templates",
                serde_json::json!({ "name": "Bad View", "scale": 100, "detail_level": "Fine", "visual_style": "HiddenLine", "applied_view_ids": [999999] }),
            ),
            (Method::PUT, "/api/studio/coordinates", serde_json::json!({ "site_name": "Bad EPSG", "crs_epsg": 100 })),
            (
                Method::PUT,
                "/api/studio/coordinates",
                serde_json::json!({ "site_name": "Bad Angle Low", "angle_to_true_north_deg": -360.0 }),
            ),
            (
                Method::PUT,
                "/api/studio/coordinates",
                serde_json::json!({ "site_name": "Bad Angle High", "angle_to_true_north_deg": 360.0 }),
            ),
            (
                Method::POST,
                "/api/studio/links",
                serde_json::json!({ "name": "Traversal", "relative_path": "../secret.rvt", "local_bounds_m": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0] }),
            ),
            (
                Method::POST,
                "/api/studio/links",
                serde_json::json!({ "name": "Bad Bounds", "relative_path": "ok.rvt", "local_bounds_m": [5.0, 0.0, 0.0, 1.0, 1.0, 1.0] }),
            ),
            (Method::POST, "/api/studio/links", serde_json::json!({ "name": "Bad Yaw", "relative_path": "ok.rvt", "yaw_deg": 9999.0 })),
        ] {
            let (st_bad, _, _) = http_call(s.addr, method, path, Some(&s.admin_tok), Some(&bad_body.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 on {path} with {bad_body}");
        }

        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        let (st_lk1, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedules/custom", Some(&s.admin_tok), Some(&sched_body)).await;
        assert_eq!(st_lk1, StatusCode::CONFLICT);
        let (st_lk2, _, _) = http_call(s.addr, Method::POST, "/api/studio/view-templates", Some(&s.admin_tok), Some(&vt_body)).await;
        assert_eq!(st_lk2, StatusCode::CONFLICT);
        let (st_lk3, _, _) = http_call(s.addr, Method::PUT, "/api/studio/coordinates", Some(&s.admin_tok), Some(&coords_body)).await;
        assert_eq!(st_lk3, StatusCode::CONFLICT);
        let (st_lk4, _, _) = http_call(s.addr, Method::POST, "/api/studio/links", Some(&s.admin_tok), Some(&link_body)).await;
        assert_eq!(st_lk4, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn studio_phase28_view_filters_color_fills_model_groups_and_2d_detailing_e2e() {
        let s = spawn_test_studio().await;
        let (level1_id, view1_id, wall_id) = {
            let w = s.state.writer.read().unwrap();
            let lv = w.levels.first().map(|l| l.id).unwrap_or(201);
            let vw = w.views.first().map(|v| v.id).unwrap_or(501);
            let el = w.elements.iter().find(|e| e.placed && e.category == CategoryId::Wall).map(|e| e.id).unwrap();
            (lv, vw, el)
        };

        // 1. RBAC: Viewer rejected with 403 on all 4 Phase 28 mutating endpoints
        for (path, body) in [
            (
                "/api/studio/view-filters",
                r#"{"name":"VF","categories":["Wall"],"rules":[{"field_name":"Mark","op":"Equals","value":"W-1"}]}"#,
            ),
            (
                "/api/studio/color-fill-schemes",
                r#"{"name":"Dept","category":"Room","parameter_name":"Department","swatches":[{"label":"Office","match_value":"Office","color_rgb":[100,150,200]}]}"#,
            ),
            ("/api/studio/model-groups", &format!(r#"{{"name":"Core","member_ids":[{wall_id}]}}"#)),
            (
                "/api/studio/detailing",
                &format!(
                    r#"{{"kind":"detail_line","view_id":{view1_id},"start_xy_m":[0.0,0.0],"end_xy_m":[2.0,0.0],"style":"ThinLines"}}"#
                ),
            ),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(body)).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 for Viewer on {path}");
        }

        // 2. View Template + Rule-Based View Filter with atomic template attachment + Undo/Redo
        let vt_body = serde_json::json!({
            "name": "Arch Plan Filter Host",
            "scale": 100,
            "detail_level": "Fine",
            "visual_style": "HiddenLine"
        })
        .to_string();
        let (st_vt, _, b_vt) = http_call(s.addr, Method::POST, "/api/studio/view-templates", Some(&s.admin_tok), Some(&vt_body)).await;
        assert_eq!(st_vt, StatusCode::CREATED, "vt create: {}", String::from_utf8_lossy(&b_vt));
        let vt_id = serde_json::from_slice::<serde_json::Value>(&b_vt).unwrap()["template"]["id"].as_u64().unwrap() as u32;

        let vf_body = serde_json::json!({
            "name": "Fire Rated Walls",
            "categories": ["Wall"],
            "rules": [{"field_name": "FireRating", "op": "Contains", "value": "2HR"}],
            "match_all": true,
            "overrides": {
                "visible": true,
                "halftone": false,
                "transparency_pct": 15,
                "projection_line_color": [220, 40, 40],
                "projection_line_weight": 6,
                "surface_fill_pattern": "Diagonal Crosshatch"
            },
            "attach_template_id": vt_id
        })
        .to_string();
        let (st_vf, _, b_vf) = http_call(s.addr, Method::POST, "/api/studio/view-filters", Some(&s.admin_tok), Some(&vf_body)).await;
        assert_eq!(st_vf, StatusCode::CREATED, "vf create: {}", String::from_utf8_lossy(&b_vf));
        let vf_json: serde_json::Value = serde_json::from_slice(&b_vf).unwrap();
        let vf_id = vf_json["id"].as_u64().unwrap() as u32;
        assert_eq!(vf_json["attached_template_id"].as_u64(), Some(vt_id as u64));

        let (st_vfg, _, b_vfg) = http_call(s.addr, Method::GET, "/api/studio/view-filters", Some(&s.viewer_tok), None).await;
        assert_eq!(st_vfg, StatusCode::OK, "vf list: {}", String::from_utf8_lossy(&b_vfg));
        let vfg_json: serde_json::Value = serde_json::from_slice(&b_vfg).unwrap();
        assert_eq!(vfg_json["count"].as_u64(), Some(1));
        assert!(s.state.writer.read().unwrap().view_templates.iter().any(|vt| vt.id == vt_id && vt.filter_ids.contains(&vf_id)));

        let (st_u1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u1, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().view_filters.len(), 0);
        assert!(!s.state.writer.read().unwrap().view_templates.iter().any(|vt| vt.id == vt_id && vt.filter_ids.contains(&vf_id)));
        let (st_r1, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r1, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().view_filters.len(), 1);
        assert!(s.state.writer.read().unwrap().view_templates.iter().any(|vt| vt.id == vt_id && vt.filter_ids.contains(&vf_id)));

        // 3. Color Fill Schemes + Undo/Redo
        let cf_body = serde_json::json!({
            "name": "Room Department Fill",
            "category": "Room",
            "parameter_name": "Department",
            "swatches": [
                {"label": "Engineering", "match_value": "ENG", "color_rgb": [66, 133, 244]},
                {"label": "Operations", "match_value": "OPS", "color_rgb": [52, 168, 83]}
            ]
        })
        .to_string();
        let (st_cf, _, b_cf) = http_call(s.addr, Method::POST, "/api/studio/color-fill-schemes", Some(&s.admin_tok), Some(&cf_body)).await;
        assert_eq!(st_cf, StatusCode::CREATED, "cf create: {}", String::from_utf8_lossy(&b_cf));
        let (st_cfg, _, b_cfg) = http_call(s.addr, Method::GET, "/api/studio/color-fill-schemes", Some(&s.viewer_tok), None).await;
        let b_cfg_s = String::from_utf8_lossy(&b_cfg);
        assert_eq!(st_cfg, StatusCode::OK, "cf list: {b_cfg_s}");
        assert!(b_cfg_s.contains("#4285F4"), "expected hex RGB swatch: {b_cfg_s}");
        let (st_u2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().color_fill_schemes.len(), 0);
        let (st_r2, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().color_fill_schemes.len(), 1);

        // 4. Model Groups (type + placed instance + native IFC4 IFCGROUP/Pset_RevCraftModelGroup + Undo/Redo)
        let mg_body = serde_json::json!({
            "name": "Typical Core Wall Group",
            "member_ids": [wall_id],
            "instances": [
                {"level_id": level1_id, "origin_m": [2.0, 3.0, 0.0], "yaw_deg": 90.0}
            ]
        })
        .to_string();
        let (st_mg, _, b_mg) = http_call(s.addr, Method::POST, "/api/studio/model-groups", Some(&s.admin_tok), Some(&mg_body)).await;
        assert_eq!(st_mg, StatusCode::CREATED, "mg create: {}", String::from_utf8_lossy(&b_mg));
        let mg_json: serde_json::Value = serde_json::from_slice(&b_mg).unwrap();
        let group_type_id = mg_json["group_type_id"].as_u64().unwrap() as u32;
        assert_eq!(mg_json["instance_ids"].as_array().unwrap().len(), 1);

        // Place second instance on existing group_type_id
        let mg_inst_body = serde_json::json!({
            "group_type_id": group_type_id,
            "instances": [
                {"level_id": level1_id, "origin_m": [8.0, 3.0, 0.0], "yaw_deg": 0.0}
            ]
        })
        .to_string();
        let (st_mg2, _, b_mg2) = http_call(s.addr, Method::POST, "/api/studio/model-groups", Some(&s.admin_tok), Some(&mg_inst_body)).await;
        assert_eq!(st_mg2, StatusCode::CREATED, "mg inst: {}", String::from_utf8_lossy(&b_mg2));
        let (st_mgg, _, b_mgg) = http_call(s.addr, Method::GET, "/api/studio/model-groups", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mgg, StatusCode::OK, "mg list: {}", String::from_utf8_lossy(&b_mgg));
        let mgg_json: serde_json::Value = serde_json::from_slice(&b_mgg).unwrap();
        assert_eq!(mgg_json["type_count"].as_u64(), Some(1));
        assert_eq!(mgg_json["instance_count"].as_u64(), Some(2));

        // Verify IFC4 export includes IFCGROUP(..., 'ModelGroup') + Pset_RevCraftModelGroup
        // and passes the 3-stage IFC4 ADD2 TC1 normative validator.
        let (st_ifc, _, b_ifc) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.viewer_tok), None).await;
        let b_ifc_s = String::from_utf8_lossy(&b_ifc);
        assert_eq!(st_ifc, StatusCode::OK);
        assert!(b_ifc_s.contains("'ModelGroup'"), "expected IFCGROUP ModelGroup in IFC4 export");
        assert!(b_ifc_s.contains("Pset_RevCraftModelGroup"), "expected Pset_RevCraftModelGroup in IFC4 export");
        assert!(b_ifc_s.contains("IFCRELASSIGNSTOGROUP"), "expected IFCRELASSIGNSTOGROUP in IFC4 export");

        let (st_val, _, b_val) = http_call(s.addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&s.viewer_tok), None).await;
        assert_eq!(st_val, StatusCode::OK, "ifc4-validation: {}", String::from_utf8_lossy(&b_val));
        let val_json: serde_json::Value = serde_json::from_slice(&b_val).unwrap();
        assert_eq!(val_json["valid"].as_bool(), Some(true), "expected valid IFC4 after ModelGroup: {val_json}");

        // Duplicate ModelGroupTypeSpec.name must return 409 Conflict; ambiguous group_type_id+name returns 400
        let (st_dup_mg, _, _) = http_call(s.addr, Method::POST, "/api/studio/model-groups", Some(&s.admin_tok), Some(&mg_body)).await;
        assert_eq!(st_dup_mg, StatusCode::CONFLICT, "expected 409 on duplicate model group type name");
        let ambig_mg = serde_json::json!({
            "group_type_id": group_type_id,
            "name": "Conflicting Name",
            "member_ids": [wall_id],
            "instances": [{"level_id": level1_id, "origin_m": [1.0, 1.0, 0.0], "yaw_deg": 0.0}]
        })
        .to_string();
        let (st_ambig, _, _) = http_call(s.addr, Method::POST, "/api/studio/model-groups", Some(&s.admin_tok), Some(&ambig_mg)).await;
        assert_eq!(st_ambig, StatusCode::BAD_REQUEST, "expected 400 on ambiguous group_type_id + name/member_ids");

        let (st_u3, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u3, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().model_group_instances.len(), 1);
        let (st_r3, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r3, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().model_group_instances.len(), 2);

        // 5. 2D Detailing (Filled Region with void + Detail Line) + Undo/Redo
        let fr_body = serde_json::json!({
            "kind": "filled_region",
            "view_id": view1_id,
            "name": "Concrete Section Hatch",
            "is_masking": false,
            "pattern_kind": "Drafting",
            "pattern_name": "ANSI31",
            "foreground_color": [90, 90, 90],
            "background_opaque": true,
            "outer_loop_xy_m": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]],
            "void_loops_xy_m": [[[1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]]]
        })
        .to_string();
        let (st_fr, _, b_fr) = http_call(s.addr, Method::POST, "/api/studio/detailing", Some(&s.admin_tok), Some(&fr_body)).await;
        assert_eq!(st_fr, StatusCode::CREATED, "fr create: {}", String::from_utf8_lossy(&b_fr));
        let fr_json: serde_json::Value = serde_json::from_slice(&b_fr).unwrap();
        assert!((fr_json["net_area_m2"].as_f64().unwrap() - 11.0).abs() < 1e-6);

        // FilledRegion Undo/Redo roundtrip + Masking Region (is_masking: true -> OST_MaskingRegion)
        let (st_ufr, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_ufr, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().filled_regions.len(), 0);
        let (st_rfr, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_rfr, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().filled_regions.len(), 1);

        let mask_body = serde_json::json!({
            "kind": "filled_region",
            "view_id": view1_id,
            "name": "Callout Mask",
            "is_masking": true,
            "pattern_kind": "Solid",
            "pattern_name": "Solid fill",
            "foreground_color": [255, 255, 255],
            "background_opaque": true,
            "outer_loop_xy_m": [[5.0, 0.0], [7.0, 0.0], [7.0, 2.0], [5.0, 2.0]]
        })
        .to_string();
        let (st_mk, _, b_mk) = http_call(s.addr, Method::POST, "/api/studio/detailing", Some(&s.admin_tok), Some(&mask_body)).await;
        assert_eq!(st_mk, StatusCode::CREATED, "masking create: {}", String::from_utf8_lossy(&b_mk));
        assert!(s.state.writer.read().unwrap().filled_regions.iter().any(|fr| fr.is_masking && fr.name == "Callout Mask"));

        let dl_body = serde_json::json!({
            "kind": "detail_line",
            "view_id": view1_id,
            "start_xy_m": [0.0, 0.0],
            "end_xy_m": [3.0, 4.0],
            "style": "Centerline",
            "line_weight": 4,
            "color": [0, 120, 215]
        })
        .to_string();
        let (st_dl, _, b_dl) = http_call(s.addr, Method::POST, "/api/studio/detailing", Some(&s.admin_tok), Some(&dl_body)).await;
        assert_eq!(st_dl, StatusCode::CREATED, "dl create: {}", String::from_utf8_lossy(&b_dl));
        let dl_json: serde_json::Value = serde_json::from_slice(&b_dl).unwrap();
        assert!((dl_json["length_m"].as_f64().unwrap() - 5.0).abs() < 1e-6);

        let (st_dg, _, b_dg) =
            http_call(s.addr, Method::GET, &format!("/api/studio/detailing?view_id={view1_id}"), Some(&s.viewer_tok), None).await;
        assert_eq!(st_dg, StatusCode::OK, "detailing list: {}", String::from_utf8_lossy(&b_dg));
        let dg_json: serde_json::Value = serde_json::from_slice(&b_dg).unwrap();
        assert_eq!(dg_json["filled_region_count"].as_u64(), Some(2));
        assert_eq!(dg_json["detail_line_count"].as_u64(), Some(1));

        let (st_u4, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
        assert_eq!(st_u4, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().detail_lines.len(), 0);
        let (st_r4, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
        assert_eq!(st_r4, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().detail_lines.len(), 1);

        // 6. MCP Tools #69-#72 (72 total) live happy-path + Viewer 403 rejection
        for (tool_name, args) in [
            (
                "revcraft_manage_view_filters",
                serde_json::json!({
                    "action": "create",
                    "name": "MCP Acoustic Filter",
                    "categories": ["Wall"],
                    "rules": [{"field_name": "STC", "op": "GreaterThan", "value": "50"}]
                }),
            ),
            (
                "revcraft_manage_color_fill_schemes",
                serde_json::json!({
                    "action": "create",
                    "name": "MCP Zone Fill",
                    "category": "Area",
                    "parameter_name": "Occupancy",
                    "swatches": [{"label": "Business", "match_value": "B", "color_rgb": [251, 188, 4]}]
                }),
            ),
            (
                "revcraft_manage_model_groups",
                serde_json::json!({
                    "action": "create",
                    "name": "MCP Bath Pod",
                    "member_ids": [wall_id],
                    "instances": [{"level_id": level1_id, "origin_m": [12.0, 4.0, 0.0], "yaw_deg": 180.0}]
                }),
            ),
            (
                "revcraft_manage_model_groups",
                serde_json::json!({
                    "action": "list"
                }),
            ),
            (
                "revcraft_create_2d_detailing",
                serde_json::json!({
                    "kind": "filled_region",
                    "view_id": view1_id,
                    "name": "MCP Slab Hatch",
                    "outer_loop_xy_m": [[0.0, 5.0], [2.0, 5.0], [2.0, 7.0], [0.0, 7.0]]
                }),
            ),
            (
                "revcraft_create_2d_detailing",
                serde_json::json!({
                    "kind": "detail_line",
                    "view_id": view1_id,
                    "start_xy_m": [1.0, 1.0],
                    "end_xy_m": [1.0, 3.0],
                    "style": "WideLines"
                }),
            ),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 28,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_m, _, b_m) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&rpc)).await;
            let b_m_s = String::from_utf8_lossy(&b_m);
            assert_eq!(st_m, StatusCode::OK, "mcp {tool_name}: {b_m_s}");
            let v: serde_json::Value = serde_json::from_slice(&b_m).unwrap();
            assert!(v.get("error").is_none(), "mcp {tool_name} error: {b_m_s}");
            assert_eq!(v["result"]["isError"].as_bool(), Some(false), "mcp {tool_name} isError: {b_m_s}");
        }

        // Viewer must be ALLOWED to call action="list" on all 3 revcraft_manage_* tools
        for tool_name in ["revcraft_manage_view_filters", "revcraft_manage_color_fill_schemes", "revcraft_manage_model_groups"] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 280,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "action": "list" } }
            })
            .to_string();
            let (st_vl, _, b_vl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            let b_vl_s = String::from_utf8_lossy(&b_vl);
            assert_eq!(st_vl, StatusCode::OK, "viewer list {tool_name}: {b_vl_s}");
            let v: serde_json::Value = serde_json::from_slice(&b_vl).unwrap();
            assert_eq!(v["result"]["isError"].as_bool(), Some(false), "expected Viewer list allowed on {tool_name}: {b_vl_s}");
        }

        for (tool_name, args) in [
            (
                "revcraft_manage_view_filters",
                serde_json::json!({ "action": "create", "name": "No", "categories": ["Wall"], "rules": [{"field_name": "Mark", "op": "Equals", "value": "A"}] }),
            ),
            (
                "revcraft_manage_color_fill_schemes",
                serde_json::json!({ "action": "create", "name": "No", "category": "Room", "parameter_name": "Dept", "swatches": [{"label": "A", "match_value": "A", "color_rgb": [1,2,3]}] }),
            ),
            ("revcraft_manage_model_groups", serde_json::json!({ "action": "create", "name": "No", "member_ids": [wall_id] })),
            (
                "revcraft_create_2d_detailing",
                serde_json::json!({ "kind": "detail_line", "view_id": view1_id, "start_xy_m": [0.0,0.0], "end_xy_m": [1.0,0.0], "style": "ThinLines" }),
            ),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 29,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_mv, _, b_mv) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st_mv, StatusCode::OK);
            let b_mv_s = String::from_utf8_lossy(&b_mv);
            let v: serde_json::Value = serde_json::from_slice(&b_mv).unwrap();
            assert!(
                v["result"]["isError"].as_bool().unwrap_or(false) || v.get("error").is_some(),
                "expected Viewer rejection on {tool_name}: {b_mv_s}"
            );
        }

        // 7. Negative 400 validation + Architecture workset lock 409
        for (path, bad_body) in [
            ("/api/studio/view-filters", serde_json::json!({"name": "No Rules", "categories": ["Wall"], "rules": []})),
            (
                "/api/studio/view-filters",
                serde_json::json!({"name": "Bad Tpl", "categories": ["Wall"], "rules": [{"field_name": "Mark", "op": "Equals", "value": "A"}], "attach_template_id": 999999}),
            ),
            (
                "/api/studio/color-fill-schemes",
                serde_json::json!({"name": "Bad Cat", "category": "Wall", "parameter_name": "Dept", "swatches": [{"label": "A", "match_value": "A", "color_rgb": [1,2,3]}]}),
            ),
            (
                "/api/studio/color-fill-schemes",
                serde_json::json!({"name": "Dup Swatch", "category": "Room", "parameter_name": "Dept", "swatches": [{"label": "A", "match_value": "X", "color_rgb": [1,2,3]}, {"label": "B", "match_value": "X", "color_rgb": [4,5,6]}]}),
            ),
            ("/api/studio/model-groups", serde_json::json!({"name": "Bad Member", "member_ids": [999999]})),
            (
                "/api/studio/model-groups",
                serde_json::json!({"name": "Bad Level", "member_ids": [wall_id], "instances": [{"level_id": 999999, "origin_m": [0.0,0.0,0.0], "yaw_deg": 0.0}]}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "detail_line", "view_id": 999999, "start_xy_m": [0.0,0.0], "end_xy_m": [1.0,0.0], "style": "ThinLines"}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "detail_line", "view_id": view1_id, "start_xy_m": [1.0,1.0], "end_xy_m": [1.0,1.0], "style": "ThinLines"}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "filled_region", "view_id": view1_id, "name": "Too Few Pts", "outer_loop_xy_m": [[0.0, 0.0], [1.0, 0.0]]}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "filled_region", "view_id": view1_id, "name": "Bowtie Self Intersect", "outer_loop_xy_m": [[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]]}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "filled_region", "view_id": view1_id, "name": "Void Outside", "outer_loop_xy_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]], "void_loops_xy_m": [[[5.0, 5.0], [6.0, 5.0], [6.0, 6.0], [5.0, 6.0]]]}),
            ),
            (
                "/api/studio/detailing",
                serde_json::json!({"kind": "filled_region", "view_id": view1_id, "name": "Out Of Bounds", "outer_loop_xy_m": [[0.0, 0.0], [50000.0, 0.0], [50000.0, 2.0], [0.0, 2.0]]}),
            ),
        ] {
            let (st_bad, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(&bad_body.to_string())).await;
            assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 on {path} with {bad_body}");
        }

        // Unknown fields on Phase 28 DTOs must be rejected by deny_unknown_fields (422)
        let unknown_vf = serde_json::json!({
            "name": "Extra",
            "categories": ["Wall"],
            "rules": [{"field_name": "Mark", "op": "Equals", "value": "A"}],
            "unexpected_key": 123
        })
        .to_string();
        let (st_unk, _, _) = http_call(s.addr, Method::POST, "/api/studio/view-filters", Some(&s.admin_tok), Some(&unknown_vf)).await;
        assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY, "expected 422 on unknown DTO field");

        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        for (path, body) in [
            ("/api/studio/view-filters", vf_body),
            ("/api/studio/color-fill-schemes", cf_body),
            ("/api/studio/model-groups", mg_body),
            ("/api/studio/detailing", dl_body),
        ] {
            let (st_lk, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(&body)).await;
            assert_eq!(st_lk, StatusCode::CONFLICT, "expected 409 lock conflict on {path}");
        }
    }

    #[tokio::test]
    async fn phase29_analytical_electrical_formulas_sheet_details_e2e() {
        let s = spawn_test_studio().await;
        let view1_id = s.state.writer.read().unwrap().views[0].id;
        let sheet1_id = s.state.writer.read().unwrap().sheets[0].id;

        // 1. Structural Analytical Model & Load Equilibrium (Node -> Node -> Member -> LoadCase -> Point/Line Loads + Undo/Redo)
        let n1_body = serde_json::json!({
            "kind": "node",
            "position_m": [0.0, 0.0, 0.0],
            "support": "Pinned"
        })
        .to_string();
        let (st_n1, _, b_n1) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&n1_body)).await;
        assert_eq!(st_n1, StatusCode::OK, "expected 200 creating analytical node 1: {b_n1:?}");
        let n1_id = serde_json::from_slice::<serde_json::Value>(&b_n1).unwrap()["created_id"].as_u64().unwrap() as u32;

        let n2_body = serde_json::json!({
            "kind": "node",
            "position_m": [6.0, 0.0, 0.0],
            "support": "RollerY"
        })
        .to_string();
        let (st_n2, _, b_n2) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&n2_body)).await;
        assert_eq!(st_n2, StatusCode::OK);
        let n2_id = serde_json::from_slice::<serde_json::Value>(&b_n2).unwrap()["created_id"].as_u64().unwrap() as u32;

        let mem_body = serde_json::json!({
            "kind": "member",
            "start_node_id": n1_id,
            "end_node_id": n2_id,
            "section_name": "W18x50",
            "area_cm2": 94.8,
            "ix_cm4": 33300.0,
            "iy_cm4": 1670.0,
            "elastic_modulus_mpa": 200000.0,
            "start_release": "Pinned",
            "end_release": "Pinned"
        })
        .to_string();
        let (st_m, _, b_m) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&mem_body)).await;
        assert_eq!(st_m, StatusCode::OK, "expected 200 creating analytical member: {b_m:?}");
        let mem_id = serde_json::from_slice::<serde_json::Value>(&b_m).unwrap()["created_id"].as_u64().unwrap() as u32;

        let lc_body = serde_json::json!({
            "kind": "load_case",
            "name": "DL1",
            "category": "Dead",
            "load_factor": 1.2
        })
        .to_string();
        let (st_lc, _, b_lc) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&lc_body)).await;
        assert_eq!(st_lc, StatusCode::OK);
        let lc_id = serde_json::from_slice::<serde_json::Value>(&b_lc).unwrap()["created_id"].as_u64().unwrap() as u32;

        // Duplicate load case name must return 409 Conflict
        let (st_lc_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&lc_body)).await;
        assert_eq!(st_lc_dup, StatusCode::CONFLICT);

        let sl_body = serde_json::json!({
            "kind": "structural_load",
            "load_case_id": lc_id,
            "target_id": mem_id,
            "load_kind": "LineLoad",
            "force_kn": [0.0, 0.0, -10.0],
            "moment_knm": [0.0, 0.0, 0.0]
        })
        .to_string();
        let (st_sl, _, b_sl) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&sl_body)).await;
        assert_eq!(st_sl, StatusCode::OK, "expected 200 creating structural load: {b_sl:?}");

        let (st_am_get, _, b_am_get) = http_call(s.addr, Method::GET, "/api/studio/analytical/model", Some(&s.viewer_tok), None).await;
        assert_eq!(st_am_get, StatusCode::OK);
        let am_j: serde_json::Value = serde_json::from_slice(&b_am_get).unwrap();
        assert_eq!(am_j["summary"]["node_count"].as_u64(), Some(2));
        assert_eq!(am_j["summary"]["member_count"].as_u64(), Some(1));
        assert_eq!(am_j["summary"]["has_boundary_support"].as_bool(), Some(true));
        // 6.0 m * -10.0 kN/m = -60.0 kN unfactored, * 1.2 = -72.0 kN factored
        assert!((am_j["summary"]["unfactored_total_force_kn"][2].as_f64().unwrap() + 60.0).abs() < 1e-6);
        assert!((am_j["summary"]["factored_total_force_kn"][2].as_f64().unwrap() + 72.0).abs() < 1e-6);

        // Undo/Redo roundtrip across all 4 analytical StudioCommand variants (Load -> LoadCase -> Member -> Node)
        let (st_u1, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u1, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().structural_loads.len(), 0);
        let (st_u_lc, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_lc, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().load_cases.len(), 0);
        let (st_u_mem, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_mem, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().analytical_members.len(), 0);
        let (st_u_n2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_n2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().analytical_nodes.len(), 1);
        for _ in 0..4 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        {
            let w_chk = s.state.writer.read().unwrap();
            assert_eq!(w_chk.analytical_nodes.len(), 2);
            assert_eq!(w_chk.analytical_members.len(), 1);
            assert_eq!(w_chk.load_cases.len(), 1);
            assert_eq!(w_chk.structural_loads.len(), 1);
        }

        // 2. Electrical Panel Schedules & Circuit Loads (JSON + CSV + Markdown + Duplicate 409 + Undo/Redo)
        let ec1_body = serde_json::json!({
            "panel_name": "LP-1",
            "circuit_number": "1",
            "description": "Lighting Level 1",
            "voltage_v": 120.0,
            "phases": 1,
            "power_factor": 0.95,
            "apparent_load_va": 1800.0,
            "demand_factor": 1.0,
            "breaker_rating_a": 20.0,
            "wire_size_awg": "#12 AWG"
        })
        .to_string();
        let (st_ec1, _, b_ec1) =
            http_call(s.addr, Method::POST, "/api/studio/mep/electrical-circuits", Some(&s.admin_tok), Some(&ec1_body)).await;
        assert_eq!(st_ec1, StatusCode::OK, "expected 200 creating electrical circuit: {b_ec1:?}");
        // Duplicate (panel_name, circuit_number) -> 409 Conflict
        let (st_ec_dup, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/mep/electrical-circuits", Some(&s.admin_tok), Some(&ec1_body)).await;
        assert_eq!(st_ec_dup, StatusCode::CONFLICT);

        let (st_ec_get, _, b_ec_get) =
            http_call(s.addr, Method::GET, "/api/studio/mep/electrical-circuits?panel_name=LP-1", Some(&s.viewer_tok), None).await;
        assert_eq!(st_ec_get, StatusCode::OK);
        let ec_j: serde_json::Value = serde_json::from_slice(&b_ec_get).unwrap();
        assert_eq!(ec_j["panels"].as_array().unwrap().len(), 1);
        assert_eq!(ec_j["panels"][0]["overloaded_circuit_count"].as_u64(), Some(0));

        let (st_ec_csv, _, b_ec_csv) =
            http_call(s.addr, Method::GET, "/api/studio/mep/electrical-circuits?panel_name=LP-1&format=csv", Some(&s.viewer_tok), None)
                .await;
        assert_eq!(st_ec_csv, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_ec_csv).contains("LP-1,1,Lighting Level 1"));

        let (st_ec_md, _, b_ec_md) = http_call(
            s.addr,
            Method::GET,
            "/api/studio/mep/electrical-circuits?panel_name=LP-1&format=markdown",
            Some(&s.viewer_tok),
            None,
        )
        .await;
        assert_eq!(st_ec_md, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b_ec_md).contains("### Panel Schedule: LP-1"));

        // Undo/Redo electrical circuit
        let (st_u2, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().electrical_circuit_loads.len(), 0);
        let (st_r2, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_r2, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().electrical_circuit_loads.len(), 1);

        // 3. Parametric Family Formulas & Constraints (Create Formula + Constraint + Evaluate + Cycle 400 + Dup 409 + Undo/Redo)
        let ff_body = serde_json::json!({
            "kind": "formula",
            "parameter_name": "Area",
            "expression": "Width * Height",
            "unit_label": "m2"
        })
        .to_string();
        let (st_ff, _, b_ff) = http_call(s.addr, Method::POST, "/api/studio/families/formulas", Some(&s.admin_tok), Some(&ff_body)).await;
        assert_eq!(st_ff, StatusCode::OK, "expected 200 creating formula: {b_ff:?}");
        // Duplicate formula parameter_name -> 409
        let (st_ff_dup, _, _) = http_call(s.addr, Method::POST, "/api/studio/families/formulas", Some(&s.admin_tok), Some(&ff_body)).await;
        assert_eq!(st_ff_dup, StatusCode::CONFLICT);

        let fc_body = serde_json::json!({
            "kind": "constraint",
            "name": "Min Area Check",
            "constraint_kind": "MinMaxBound",
            "parameter_name": "Area",
            "min_value": 2.0,
            "max_value": 20.0
        })
        .to_string();
        let (st_fc, _, b_fc) = http_call(s.addr, Method::POST, "/api/studio/families/formulas", Some(&s.admin_tok), Some(&fc_body)).await;
        assert_eq!(st_fc, StatusCode::OK, "expected 200 creating constraint: {b_fc:?}");

        let eval_body = serde_json::json!({
            "base_values": { "Width": 2.5, "Height": 3.0 }
        })
        .to_string();
        let (st_ev, _, b_ev) =
            http_call(s.addr, Method::POST, "/api/studio/families/formulas/evaluate", Some(&s.viewer_tok), Some(&eval_body)).await;
        assert_eq!(st_ev, StatusCode::OK, "expected 200 evaluating formulas: {b_ev:?}");
        let ev_j: serde_json::Value = serde_json::from_slice(&b_ev).unwrap();
        assert!((ev_j["values"]["Area"].as_f64().unwrap() - 7.5).abs() < 1e-6);
        assert_eq!(ev_j["all_constraints_satisfied"].as_bool(), Some(true));

        // Constraint violation check (Area = 0.5 < min_value 2.0 -> all_constraints_satisfied: false)
        let eval_viol_body = serde_json::json!({
            "base_values": { "Width": 0.5, "Height": 1.0 }
        })
        .to_string();
        let (st_ev_v, _, b_ev_v) =
            http_call(s.addr, Method::POST, "/api/studio/families/formulas/evaluate", Some(&s.viewer_tok), Some(&eval_viol_body)).await;
        assert_eq!(st_ev_v, StatusCode::OK);
        let ev_vj: serde_json::Value = serde_json::from_slice(&b_ev_v).unwrap();
        assert_eq!(ev_vj["all_constraints_satisfied"].as_bool(), Some(false));

        // Cyclic formula dependency must be rejected with 400 Bad Request and rolled back
        let cyc_a = serde_json::json!({
            "kind": "formula",
            "parameter_name": "CycleA",
            "expression": "CycleB + 1"
        })
        .to_string();
        let (st_ca, _, _) = http_call(s.addr, Method::POST, "/api/studio/families/formulas", Some(&s.admin_tok), Some(&cyc_a)).await;
        assert_eq!(st_ca, StatusCode::OK);
        let cyc_b = serde_json::json!({
            "kind": "formula",
            "parameter_name": "CycleB",
            "expression": "CycleA + 1"
        })
        .to_string();
        let (st_cb, _, _) = http_call(s.addr, Method::POST, "/api/studio/families/formulas", Some(&s.admin_tok), Some(&cyc_b)).await;
        assert_eq!(st_cb, StatusCode::BAD_REQUEST, "expected 400 on cyclic formula dependency");
        assert!(!s.state.writer.read().unwrap().family_formulas.iter().any(|f| f.parameter_name == "CycleB"));

        // Undo/Redo roundtrip for FamilyFormulaCreated (CycleA) and FamilyConstraintCreated (Min Area Check)
        let (st_u_ff, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_ff, StatusCode::OK);
        assert!(!s.state.writer.read().unwrap().family_formulas.iter().any(|f| f.parameter_name == "CycleA"));
        let (st_u_fc, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_fc, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().family_constraints.len(), 0);
        let (st_r_fc, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_r_fc, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().family_constraints.len(), 1);

        // 4. Detail Components, Custom Title Blocks & Drawing List
        let dc_body = serde_json::json!({
            "kind": "detail_component",
            "view_id": view1_id,
            "family_name": "Break Line",
            "type_name": "Standard",
            "origin_m": [2.0, 1.5],
            "width_m": 1.2,
            "height_m": 0.4,
            "rotation_deg": 0.0,
            "mirrored": false,
            "draw_order": 10
        })
        .to_string();
        let (st_dc, _, b_dc) =
            http_call(s.addr, Method::POST, "/api/studio/documentation/sheet-details", Some(&s.admin_tok), Some(&dc_body)).await;
        assert_eq!(st_dc, StatusCode::OK, "expected 200 creating detail component: {b_dc:?}");

        let tb_body = serde_json::json!({
            "kind": "title_block",
            "sheet_id": sheet1_id,
            "family_name": "E1 30x42 Horizontal",
            "type_name": "Standard",
            "paper_size": "IsoA1",
            "drawn_by": "J.M.",
            "checked_by": "A.R.",
            "issue_date": "2026-12-26",
            "project_number": "RC-2026-01",
            "project_name": "RevCraft Tower",
            "client_name": "Acme Architecture",
            "scale_label": "1:100",
            "custom_parameters": [["Discipline", "Architectural"]]
        })
        .to_string();
        let (st_tb, _, b_tb) =
            http_call(s.addr, Method::POST, "/api/studio/documentation/sheet-details", Some(&s.admin_tok), Some(&tb_body)).await;
        assert_eq!(st_tb, StatusCode::OK, "expected 200 creating title block: {b_tb:?}");
        // Duplicate title block on same sheet -> 409 Conflict
        let (st_tb_dup, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/documentation/sheet-details", Some(&s.admin_tok), Some(&tb_body)).await;
        assert_eq!(st_tb_dup, StatusCode::CONFLICT);

        let (st_sd_get, _, b_sd_get) =
            http_call(s.addr, Method::GET, "/api/studio/documentation/sheet-details", Some(&s.viewer_tok), None).await;
        assert_eq!(st_sd_get, StatusCode::OK);
        let sd_j: serde_json::Value = serde_json::from_slice(&b_sd_get).unwrap();
        assert_eq!(sd_j["detail_components"].as_array().unwrap().len(), 1);
        assert_eq!(sd_j["title_blocks"].as_array().unwrap().len(), 1);
        assert!(!sd_j["drawing_list"]["rows"].as_array().unwrap().is_empty());

        // Undo/Redo roundtrip for TitleBlockCreated and DetailComponentCreated
        let (st_u_tb, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_tb, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().title_blocks.len(), 0);
        let (st_u_dc, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), Some("{}")).await;
        assert_eq!(st_u_dc, StatusCode::OK);
        assert_eq!(s.state.writer.read().unwrap().detail_components.len(), 0);
        for _ in 0..2 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), Some("{}")).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        assert_eq!(s.state.writer.read().unwrap().detail_components.len(), 1);
        assert_eq!(s.state.writer.read().unwrap().title_blocks.len(), 1);

        // Verify full .rvt build succeeds with all Phase 29 engineering entities populated
        let (st_rvt, _, b_rvt) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.viewer_tok), None).await;
        assert_eq!(st_rvt, StatusCode::OK, "expected .rvt export 200 with Phase 29 entities");
        assert!(b_rvt.len() >= 4096);

        // 5. MCP Tools #73-#76 (76 total): list/evaluate allowed for Viewer; create allowed for Admin, blocked for Viewer
        for (tool_name, args) in [
            (
                "revcraft_manage_analytical_model",
                serde_json::json!({ "action": "create", "kind": "node", "position_m": [12.0, 0.0, 0.0], "support": "Fixed" }),
            ),
            ("revcraft_manage_analytical_model", serde_json::json!({ "action": "list" })),
            (
                "revcraft_manage_electrical_circuits",
                serde_json::json!({
                    "action": "create",
                    "panel_name": "LP-1",
                    "circuit_number": "3",
                    "description": "Receptacles",
                    "voltage_v": 120.0,
                    "phases": 1,
                    "power_factor": 0.9,
                    "apparent_load_va": 1200.0,
                    "demand_factor": 1.0,
                    "breaker_rating_a": 20.0,
                    "wire_size_awg": "#12 AWG"
                }),
            ),
            ("revcraft_manage_electrical_circuits", serde_json::json!({ "action": "list", "panel_name": "LP-1" })),
            (
                "revcraft_manage_family_formulas",
                serde_json::json!({ "action": "evaluate", "base_values": { "Width": 4.0, "Height": 2.0 } }),
            ),
            ("revcraft_manage_family_formulas", serde_json::json!({ "action": "list" })),
            (
                "revcraft_manage_sheet_details",
                serde_json::json!({
                    "action": "create",
                    "kind": "detail_component",
                    "view_id": view1_id,
                    "family_name": "MCP North Arrow",
                    "type_name": "Default",
                    "origin_m": [3.0, 3.0],
                    "width_m": 0.8,
                    "height_m": 0.8
                }),
            ),
            ("revcraft_manage_sheet_details", serde_json::json!({ "action": "list" })),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 29,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_m, _, b_m) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.admin_tok), Some(&rpc)).await;
            let b_m_s = String::from_utf8_lossy(&b_m);
            assert_eq!(st_m, StatusCode::OK, "mcp {tool_name}: {b_m_s}");
            let v: serde_json::Value = serde_json::from_slice(&b_m).unwrap();
            assert!(v.get("error").is_none(), "mcp {tool_name} error: {b_m_s}");
            assert_eq!(v["result"]["isError"].as_bool(), Some(false), "mcp {tool_name} isError: {b_m_s}");
        }

        // Viewer allowed on list/evaluate; blocked on create
        for (tool_name, args) in [
            ("revcraft_manage_analytical_model", serde_json::json!({ "action": "list" })),
            ("revcraft_manage_electrical_circuits", serde_json::json!({ "action": "list" })),
            ("revcraft_manage_family_formulas", serde_json::json!({ "action": "list" })),
            (
                "revcraft_manage_family_formulas",
                serde_json::json!({ "action": "evaluate", "base_values": { "Width": 3.0, "Height": 2.0 } }),
            ),
            ("revcraft_manage_sheet_details", serde_json::json!({ "action": "list" })),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 290,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_vl, _, b_vl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            let b_vl_s = String::from_utf8_lossy(&b_vl);
            assert_eq!(st_vl, StatusCode::OK, "viewer {tool_name}: {b_vl_s}");
            let v: serde_json::Value = serde_json::from_slice(&b_vl).unwrap();
            assert_eq!(v["result"]["isError"].as_bool(), Some(false), "expected Viewer allowed on {tool_name}: {b_vl_s}");
        }

        for (tool_name, args) in [
            (
                "revcraft_manage_analytical_model",
                serde_json::json!({ "action": "create", "kind": "node", "position_m": [1.0, 2.0, 0.0], "support": "Free" }),
            ),
            (
                "revcraft_manage_electrical_circuits",
                serde_json::json!({
                    "action": "create",
                    "panel_name": "LP-1",
                    "circuit_number": "99",
                    "description": "Blocked",
                    "voltage_v": 120.0,
                    "phases": 1,
                    "power_factor": 0.9,
                    "apparent_load_va": 600.0,
                    "demand_factor": 1.0,
                    "breaker_rating_a": 15.0,
                    "wire_size_awg": "#14 AWG"
                }),
            ),
            (
                "revcraft_manage_family_formulas",
                serde_json::json!({ "action": "create", "kind": "formula", "parameter_name": "BlockedP", "expression": "Width + 1" }),
            ),
            (
                "revcraft_manage_sheet_details",
                serde_json::json!({
                    "action": "create",
                    "kind": "detail_component",
                    "view_id": view1_id,
                    "family_name": "Blocked",
                    "type_name": "Std",
                    "origin_m": [0.0, 0.0],
                    "width_m": 1.0,
                    "height_m": 1.0
                }),
            ),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 291,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_vb, _, b_vb) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            let b_vb_s = String::from_utf8_lossy(&b_vb);
            assert_eq!(st_vb, StatusCode::OK, "viewer create {tool_name}: {b_vb_s}");
            let v: serde_json::Value = serde_json::from_slice(&b_vb).unwrap();
            assert_eq!(v["result"]["isError"].as_bool(), Some(true), "expected Viewer create blocked on {tool_name}: {b_vb_s}");
        }

        // Unknown DTO field -> 422
        let unk_body = serde_json::json!({
            "kind": "node",
            "position_m": [0.0, 0.0, 0.0],
            "support": "Free",
            "bogus_field": 1
        })
        .to_string();
        let (st_unk, _, _) = http_call(s.addr, Method::POST, "/api/studio/analytical/model", Some(&s.admin_tok), Some(&unk_body)).await;
        assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY);

        // Workset lock conflict checks: Structure, MEP, Architecture
        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", now_ws, 300).unwrap();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", now_ws, 300).unwrap();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        for (path, body) in [
            ("/api/studio/analytical/model", n1_body),
            ("/api/studio/mep/electrical-circuits", ec1_body),
            ("/api/studio/families/formulas", ff_body),
            ("/api/studio/documentation/sheet-details", dc_body),
        ] {
            let (st_lk, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(&body)).await;
            assert_eq!(st_lk, StatusCode::CONFLICT, "expected 409 workset lock conflict on {path}");
        }
    }

    #[tokio::test]
    async fn phase30_scope_boxes_shared_params_links_code_audit_e2e() {
        let s = spawn_test_studio().await;

        // 1. Scope Boxes: create valid scope box enclosing a newly created wall, evaluate OBB containment
        let w_body = serde_json::json!({
            "category": "Wall",
            "x_m": 1.0,
            "y_m": 1.0,
            "z_m": 0.0,
            "length_x_m": 4.0,
            "width_y_m": 0.3,
            "height_z_m": 3.0
        })
        .to_string();
        let (st_w, _, b_w) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&w_body)).await;
        assert_eq!(st_w, StatusCode::CREATED, "wall create: {}", String::from_utf8_lossy(&b_w));
        let w_val: serde_json::Value = serde_json::from_slice(&b_w).unwrap();
        let wall_id = w_val["id"].as_u64().unwrap() as u32;

        let sb_body = serde_json::json!({
            "name": "Core Tower Scope Box",
            "min_m": [0.0, 0.0, -0.5],
            "max_m": [6.0, 4.0, 4.0],
            "yaw_deg": 0.0
        })
        .to_string();
        let (st_sb, _, b_sb) = http_call(s.addr, Method::POST, "/api/studio/scope-boxes", Some(&s.admin_tok), Some(&sb_body)).await;
        assert_eq!(st_sb, StatusCode::CREATED, "scope box create: {}", String::from_utf8_lossy(&b_sb));
        let sb_val: serde_json::Value = serde_json::from_slice(&b_sb).unwrap();
        assert_eq!(sb_val["summary"]["total_scope_boxes"], 1);
        let contained = sb_val["summary"]["scope_boxes"][0]["contained_element_ids"].as_array().unwrap();
        assert!(contained.iter().any(|v| v.as_u64() == Some(wall_id as u64)), "expected wall {wall_id} inside scope box");

        // Invalid scope box bounds (max <= min) -> 400
        let bad_sb = serde_json::json!({
            "name": "Inverted Box",
            "min_m": [5.0, 5.0, 0.0],
            "max_m": [1.0, 1.0, 3.0]
        })
        .to_string();
        let (st_bad_sb, _, _) = http_call(s.addr, Method::POST, "/api/studio/scope-boxes", Some(&s.admin_tok), Some(&bad_sb)).await;
        assert_eq!(st_bad_sb, StatusCode::BAD_REQUEST);

        // 2. Shared Parameters & Project Information
        let sp_def = serde_json::json!({
            "kind": "definition",
            "name": "STC_Acoustic_Rating",
            "group_name": "Acoustics",
            "data_type": "integer",
            "binding": "instance",
            "categories": ["Wall", "Door"]
        })
        .to_string();
        let (st_spd, _, b_spd) = http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&sp_def)).await;
        assert_eq!(st_spd, StatusCode::CREATED, "shared param def: {}", String::from_utf8_lossy(&b_spd));
        let spd_val: serde_json::Value = serde_json::from_slice(&b_spd).unwrap();
        let param_id = spd_val["created_id"].as_u64().unwrap() as u32;
        assert_eq!(spd_val["summary"]["definition_count"], 1);

        // Type mismatch (non-integer for integer param) -> 400
        let bad_spv = serde_json::json!({
            "kind": "value",
            "parameter_id": param_id,
            "element_id": wall_id,
            "value": "not-an-int"
        })
        .to_string();
        let (st_bad_spv, _, _) = http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&bad_spv)).await;
        assert_eq!(st_bad_spv, StatusCode::BAD_REQUEST);

        // Valid integer value
        let sp_val_req = serde_json::json!({
            "kind": "value",
            "parameter_id": param_id,
            "element_id": wall_id,
            "value": "55"
        })
        .to_string();
        let (st_spv, _, b_spv) =
            http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&sp_val_req)).await;
        assert_eq!(st_spv, StatusCode::CREATED, "shared param value: {}", String::from_utf8_lossy(&b_spv));
        let spv_json: serde_json::Value = serde_json::from_slice(&b_spv).unwrap();
        assert_eq!(spv_json["summary"]["value_count"], 1);

        // Update Project Info
        let pi_req = serde_json::json!({
            "kind": "project_info",
            "organization_name": "RevCraft Architects",
            "building_name": "Tower A",
            "project_number": "RC-2026-030",
            "project_status": "CD 90%"
        })
        .to_string();
        let (st_pi, _, b_pi) = http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&pi_req)).await;
        assert_eq!(st_pi, StatusCode::CREATED, "project info: {}", String::from_utf8_lossy(&b_pi));
        let pi_json: serde_json::Value = serde_json::from_slice(&b_pi).unwrap();
        assert_eq!(pi_json["summary"]["project_info"]["project_number"], "RC-2026-030");

        // 3. Linked Models & Copy/Monitor
        // Path traversal must fail -> 400
        let bad_link = serde_json::json!({
            "name": "Evil Link",
            "source_path": "../secret.rvt",
            "format": "rvt",
            "discipline": "structure"
        })
        .to_string();
        let (st_bad_link, _, _) = http_call(s.addr, Method::POST, "/api/studio/linked-models", Some(&s.admin_tok), Some(&bad_link)).await;
        assert_eq!(st_bad_link, StatusCode::BAD_REQUEST);

        // Valid linked model with 1 aligned level (Level 1 @ 0.0m) + 1 drifted level (Level 2 @ 4.15m vs host 3.6m/3.0m)
        let link_req = serde_json::json!({
            "name": "STR_Core_Model",
            "source_path": "links/str_core.rvt",
            "format": "rvt",
            "discipline": "structure",
            "positioning": "shared_coordinates",
            "reference_type": "overlay",
            "loaded": true,
            "monitored_levels": [
                { "level_name": "Level 1", "elevation_m": 0.0 },
                { "level_name": "Roof Penthouse", "elevation_m": 42.0 }
            ]
        })
        .to_string();
        let (st_lk, _, b_lk) = http_call(s.addr, Method::POST, "/api/studio/linked-models", Some(&s.admin_tok), Some(&link_req)).await;
        assert_eq!(st_lk, StatusCode::CREATED, "linked model: {}", String::from_utf8_lossy(&b_lk));
        let lk_json: serde_json::Value = serde_json::from_slice(&b_lk).unwrap();
        assert_eq!(lk_json["summary"]["link_count"], 1);
        assert_eq!(lk_json["summary"]["missing_level_count"], 1);

        // 4. IBC 2024 / ADA 2010 Building Code Audit + SARIF
        let code_req = serde_json::json!({
            "strict_metric_815mm": true,
            "include_sarif": true
        })
        .to_string();
        let (st_code, _, b_code) =
            http_call(s.addr, Method::POST, "/api/studio/code-compliance", Some(&s.viewer_tok), Some(&code_req)).await;
        assert_eq!(st_code, StatusCode::OK, "code compliance: {}", String::from_utf8_lossy(&b_code));
        let code_json: serde_json::Value = serde_json::from_slice(&b_code).unwrap();
        assert_eq!(code_json["strict_metric_815mm"], true);
        assert_eq!(code_json["sarif"]["version"], "2.1.0");

        // 5. Undo/Redo roundtrip across all 5 Phase 30 StudioCommand variants
        // Stack top-to-bottom: LinkedModelCreated, ProjectInfoUpdated, SharedParameterValueSet, SharedParameterDefCreated, ScopeBoxCreated
        for _ in 0..5 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (_, _, b_sb_u) = http_call(s.addr, Method::GET, "/api/studio/scope-boxes", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_sb_u).unwrap()["total_scope_boxes"], 0);
        let (_, _, b_sp_u) = http_call(s.addr, Method::GET, "/api/studio/shared-parameters", Some(&s.viewer_tok), None).await;
        let sp_u: serde_json::Value = serde_json::from_slice(&b_sp_u).unwrap();
        assert_eq!(sp_u["definition_count"], 0);
        assert_eq!(sp_u["value_count"], 0);
        assert_eq!(sp_u["project_info"]["project_number"], "");
        let (_, _, b_lm_u) = http_call(s.addr, Method::GET, "/api/studio/linked-models", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_lm_u).unwrap()["link_count"], 0);

        for _ in 0..5 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (_, _, b_sb_r) = http_call(s.addr, Method::GET, "/api/studio/scope-boxes", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_sb_r).unwrap()["total_scope_boxes"], 1);
        let (_, _, b_sp_r) = http_call(s.addr, Method::GET, "/api/studio/shared-parameters", Some(&s.viewer_tok), None).await;
        let sp_r: serde_json::Value = serde_json::from_slice(&b_sp_r).unwrap();
        assert_eq!(sp_r["definition_count"], 1);
        assert_eq!(sp_r["value_count"], 1);
        assert_eq!(sp_r["project_info"]["project_number"], "RC-2026-030");
        let (_, _, b_lm_r) = http_call(s.addr, Method::GET, "/api/studio/linked-models", Some(&s.viewer_tok), None).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_lm_r).unwrap()["link_count"], 1);

        // 6. MCP tools #77-#80 discovery & call
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 300, "method": "tools/list", "params": {} }).to_string();
        let (st_tl, _, b_tl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st_tl, StatusCode::OK);
        let tl_val: serde_json::Value = serde_json::from_slice(&b_tl).unwrap();
        let tools_arr = tl_val["result"]["tools"].as_array().unwrap();
        assert_eq!(tools_arr.len(), 128, "expected 128 MCP tools after Phase 42");
        for expected in [
            "revcraft_manage_scope_boxes",
            "revcraft_manage_shared_parameters",
            "revcraft_manage_linked_models",
            "revcraft_audit_building_code",
        ] {
            assert!(tools_arr.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
        }

        // 7. Round 2 hardened checks:
        // (a) Rotated Scope Box (yaw_deg = 45) OBB vs AABB exclusion
        let el_in_body = serde_json::json!({
            "category": "Column",
            "x_m": 20.3,
            "y_m": 20.3,
            "z_m": 0.0,
            "length_x_m": 0.4,
            "width_y_m": 0.4,
            "height_z_m": 2.5
        })
        .to_string();
        let (st_in, _, b_in) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&el_in_body)).await;
        assert_eq!(st_in, StatusCode::CREATED);
        let in_id = serde_json::from_slice::<serde_json::Value>(&b_in).unwrap()["id"].as_u64().unwrap() as u32;

        // Inside the unrotated bounding box of the 45-deg rotated 4x2 box around (20,20), but outside the rotated OBB
        let el_out_body = serde_json::json!({
            "category": "Column",
            "x_m": 18.0,
            "y_m": 21.5,
            "z_m": 0.0,
            "length_x_m": 0.2,
            "width_y_m": 0.2,
            "height_z_m": 2.5
        })
        .to_string();
        let (st_out, _, b_out) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&el_out_body)).await;
        assert_eq!(st_out, StatusCode::CREATED);
        let out_id = serde_json::from_slice::<serde_json::Value>(&b_out).unwrap()["id"].as_u64().unwrap() as u32;

        let rot_sb_body = serde_json::json!({
            "name": "Rotated Wing 45deg",
            "min_m": [18.0, 19.0, 0.0],
            "max_m": [22.0, 21.0, 3.0],
            "yaw_deg": 45.0
        })
        .to_string();
        let (st_rsb, _, b_rsb) = http_call(s.addr, Method::POST, "/api/studio/scope-boxes", Some(&s.admin_tok), Some(&rot_sb_body)).await;
        assert_eq!(st_rsb, StatusCode::CREATED, "rotated scope box: {}", String::from_utf8_lossy(&b_rsb));
        let rsb_val: serde_json::Value = serde_json::from_slice(&b_rsb).unwrap();
        let rsb_entry = rsb_val["summary"]["scope_boxes"].as_array().unwrap().iter().find(|b| b["name"] == "Rotated Wing 45deg").unwrap();
        let rsb_ids = rsb_entry["contained_element_ids"].as_array().unwrap();
        assert!(rsb_ids.iter().any(|v| v.as_u64() == Some(in_id as u64)), "expected inside column {in_id} in rotated OBB");
        assert!(!rsb_ids.iter().any(|v| v.as_u64() == Some(out_id as u64)), "expected corner column {out_id} outside rotated OBB");

        // (b) Shared Parameter category mismatch (Column on Wall/Door-only param -> 400) & type-binding enforcement
        let cat_mismatch = serde_json::json!({
            "kind": "value",
            "parameter_id": param_id,
            "element_id": in_id,
            "value": "50"
        })
        .to_string();
        let (st_cm, _, _) = http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&cat_mismatch)).await;
        assert_eq!(st_cm, StatusCode::BAD_REQUEST, "expected category mismatch 400");

        let type_def_req = serde_json::json!({
            "kind": "definition",
            "name": "UL_Fire_Assembly_Code",
            "group_name": "Fire Protection",
            "data_type": "text",
            "binding": "type",
            "categories": ["Wall"]
        })
        .to_string();
        let (st_td, _, b_td) =
            http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&type_def_req)).await;
        assert_eq!(st_td, StatusCode::CREATED);
        let type_param_id = serde_json::from_slice::<serde_json::Value>(&b_td).unwrap()["created_id"].as_u64().unwrap() as u32;

        // Type-bound param on instance wall_id -> 400; on seeded Wall family type 101 -> 201
        let bad_type_val = serde_json::json!({
            "kind": "value",
            "parameter_id": type_param_id,
            "element_id": wall_id,
            "value": "UL-U419"
        })
        .to_string();
        let (st_btv, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&bad_type_val)).await;
        assert_eq!(st_btv, StatusCode::BAD_REQUEST, "expected type-binding mismatch 400 on instance id");

        let ok_type_val = serde_json::json!({
            "kind": "value",
            "parameter_id": type_param_id,
            "element_id": 101,
            "value": "UL-U419"
        })
        .to_string();
        let (st_otv, _, b_otv) =
            http_call(s.addr, Method::POST, "/api/studio/shared-parameters", Some(&s.admin_tok), Some(&ok_type_val)).await;
        assert_eq!(st_otv, StatusCode::CREATED, "type-bound value on family 101: {}", String::from_utf8_lossy(&b_otv));

        // (c) Linked Model Copy/Monitor elevation_drift alert (> 5mm)
        let drift_link = serde_json::json!({
            "name": "MEP_Riser_Model",
            "source_path": "links/mep_riser.ifc",
            "format": "ifc",
            "discipline": "mep",
            "monitored_levels": [
                { "level_name": "Level 1", "elevation_m": 0.05 }
            ]
        })
        .to_string();
        let (st_dl, _, b_dl) = http_call(s.addr, Method::POST, "/api/studio/linked-models", Some(&s.admin_tok), Some(&drift_link)).await;
        assert_eq!(st_dl, StatusCode::CREATED, "drift link: {}", String::from_utf8_lossy(&b_dl));
        let dl_val: serde_json::Value = serde_json::from_slice(&b_dl).unwrap();
        assert_eq!(dl_val["summary"]["drift_alert_count"], 1);
        assert!(
            dl_val["summary"]["alerts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["link_name"] == "MEP_Riser_Model" && a["status"] == "elevation_drift")
        );

        // (d) Viewer RBAC: HTTP 403 and MCP FORBIDDEN_ROLE on all 3 mutating Phase 30 endpoints/tools
        for (path, body) in
            [("/api/studio/scope-boxes", &sb_body), ("/api/studio/shared-parameters", &sp_def), ("/api/studio/linked-models", &link_req)]
        {
            let (st_v403, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(body)).await;
            assert_eq!(st_v403, StatusCode::FORBIDDEN, "expected 403 for Viewer POST {path}");
        }
        for (tool_name, args) in [
            (
                "revcraft_manage_scope_boxes",
                serde_json::json!({ "action": "create", "name": "VBox", "min_m": [0, 0, 0], "max_m": [2, 2, 2] }),
            ),
            (
                "revcraft_manage_shared_parameters",
                serde_json::json!({ "action": "create", "kind": "project_info", "project_number": "V1" }),
            ),
            (
                "revcraft_manage_linked_models",
                serde_json::json!({ "action": "create", "name": "VLink", "source_path": "v.rvt", "format": "rvt", "discipline": "structure" }),
            ),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 301,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_mr, _, b_mr) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st_mr, StatusCode::OK);
            let mv: serde_json::Value = serde_json::from_slice(&b_mr).unwrap();
            assert_eq!(mv["result"]["isError"].as_bool(), Some(true));
            assert_eq!(mv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
        }

        // (e) Unknown DTO field -> 422 Unprocessable Entity
        for (path, body) in [
            ("/api/studio/scope-boxes", r#"{"name":"U","min_m":[0,0,0],"max_m":[1,1,1],"bogus":1}"#),
            ("/api/studio/shared-parameters", r#"{"kind":"project_info","project_number":"X","bogus":1}"#),
            ("/api/studio/linked-models", r#"{"name":"U","source_path":"u.rvt","format":"rvt","discipline":"structure","bogus":1}"#),
            ("/api/studio/code-compliance", r#"{"strict_metric_815mm":false,"bogus":1}"#),
        ] {
            let (st_422, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY, "expected 422 unknown field on {path}");
        }

        // (f) Workset lock conflict (409) on Architecture across all 3 mutating Phase 30 endpoints
        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        for (path, body) in [
            ("/api/studio/scope-boxes", r#"{"name":"LockedBox","min_m":[0,0,0],"max_m":[2,2,2]}"#),
            ("/api/studio/shared-parameters", r#"{"kind":"project_info","project_number":"LOCKED"}"#),
            ("/api/studio/linked-models", r#"{"name":"LockedLink","source_path":"l.rvt","format":"rvt","discipline":"structure"}"#),
        ] {
            let (st_409, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st_409, StatusCode::CONFLICT, "expected 409 workset conflict on {path}");
        }
    }

    #[tokio::test]
    async fn phase31_phase_filters_materials_warnings_structural_code_e2e() {
        let s = spawn_test_studio().await;

        // Seed 2 architectural/structural elements: Wall + Beam + Column
        let wall_req = serde_json::json!({
            "category": "Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0
        })
        .to_string();
        let (st_w, _, b_w) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&wall_req)).await;
        assert_eq!(st_w, StatusCode::CREATED);
        let wall_id = serde_json::from_slice::<serde_json::Value>(&b_w).unwrap()["id"].as_u64().unwrap() as u32;

        let beam_req = serde_json::json!({
            "category": "Beam",
            "x_m": 0.0, "y_m": 0.0, "z_m": 3.0,
            "length_x_m": 5.0, "width_y_m": 0.30, "height_z_m": 0.50
        })
        .to_string();
        let (st_b, _, b_b) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&beam_req)).await;
        assert_eq!(st_b, StatusCode::CREATED);
        let beam_id = serde_json::from_slice::<serde_json::Value>(&b_b).unwrap()["id"].as_u64().unwrap() as u32;

        let col_req = serde_json::json!({
            "category": "Column",
            "x_m": 5.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 0.40, "width_y_m": 0.40, "height_z_m": 3.0
        })
        .to_string();
        let (st_c, _, b_c) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&col_req)).await;
        assert_eq!(st_c, StatusCode::CREATED);
        let col_id = serde_json::from_slice::<serde_json::Value>(&b_c).unwrap()["id"].as_u64().unwrap() as u32;

        // 1. Phase Filters & Element Phasing
        let pf_req = serde_json::json!({
            "kind": "filter",
            "name": "Show Demo + New",
            "new_display": "by_category",
            "existing_display": "not_displayed",
            "demolished_display": "overridden",
            "temporary_display": "not_displayed"
        })
        .to_string();
        let (st_pf, _, b_pf) = http_call(s.addr, Method::POST, "/api/studio/phase-filters", Some(&s.admin_tok), Some(&pf_req)).await;
        assert_eq!(st_pf, StatusCode::CREATED, "phase filter: {}", String::from_utf8_lossy(&b_pf));
        let pf_val: serde_json::Value = serde_json::from_slice(&b_pf).unwrap();
        assert_eq!(pf_val["summary"]["total_filters"], 1);

        // Assign wall as Existing -> Demolished in New Construction
        let assign_phase = serde_json::json!({
            "kind": "assign",
            "element_id": wall_id,
            "phase_created": "Existing",
            "phase_demolished": "New Construction"
        })
        .to_string();
        let (st_ap, _, b_ap) = http_call(s.addr, Method::POST, "/api/studio/phase-filters", Some(&s.admin_tok), Some(&assign_phase)).await;
        assert_eq!(st_ap, StatusCode::CREATED, "assign phase: {}", String::from_utf8_lossy(&b_ap));
        let ap_val: serde_json::Value = serde_json::from_slice(&b_ap).unwrap();
        assert!(ap_val["summary"]["demolished_count"].as_u64().unwrap_or(0) >= 1);

        // 2. Materials & Fill Patterns
        let hatch_req = serde_json::json!({
            "kind": "fill_pattern",
            "name": "Concrete Cut Hatch",
            "target": "drafting",
            "angle_deg": 45.0,
            "line_spacing_mm": 3.0,
            "crosshatch_angle_deg": 135.0
        })
        .to_string();
        let (st_fp, _, b_fp) = http_call(s.addr, Method::POST, "/api/studio/materials", Some(&s.admin_tok), Some(&hatch_req)).await;
        assert_eq!(st_fp, StatusCode::CREATED, "fill pattern: {}", String::from_utf8_lossy(&b_fp));
        let fp_id = serde_json::from_slice::<serde_json::Value>(&b_fp).unwrap()["created_id"].as_u64().unwrap() as u32;

        let mat_req = serde_json::json!({
            "kind": "material",
            "name": "Cast-in-Place Concrete C30/37",
            "material_class": "concrete",
            "thermal_conductivity_w_mk": 1.65,
            "density_kg_m3": 2400.0,
            "specific_heat_j_kgk": 880.0,
            "youngs_modulus_gpa": 33.0,
            "embodied_carbon_kgco2e_per_kg": 0.14,
            "appearance_hex": "#A8A8A8",
            "cut_pattern_id": fp_id
        })
        .to_string();
        let (st_mat, _, b_mat) = http_call(s.addr, Method::POST, "/api/studio/materials", Some(&s.admin_tok), Some(&mat_req)).await;
        assert_eq!(st_mat, StatusCode::CREATED, "material: {}", String::from_utf8_lossy(&b_mat));
        let mat_id = serde_json::from_slice::<serde_json::Value>(&b_mat).unwrap()["created_id"].as_u64().unwrap() as u32;

        let assign_mat = serde_json::json!({
            "kind": "assign",
            "element_id": beam_id,
            "material_id": mat_id
        })
        .to_string();
        let (st_am, _, b_am) = http_call(s.addr, Method::POST, "/api/studio/materials", Some(&s.admin_tok), Some(&assign_mat)).await;
        assert_eq!(st_am, StatusCode::CREATED, "assign material: {}", String::from_utf8_lossy(&b_am));
        let am_val: serde_json::Value = serde_json::from_slice(&b_am).unwrap();
        assert_eq!(am_val["summary"]["assigned_element_count"], 1);
        assert_eq!(am_val["summary"]["volume_basis"], "gross_aabb_estimate");
        let carbon = am_val["summary"]["gross_bbox_embodied_carbon_kgco2e_est"].as_f64().unwrap();
        // Beam 5.0 * 0.30 * 0.50 = 0.75 m^3 * 2400 kg/m^3 * 0.14 kgCO2e/kg = 252.0 kgCO2e
        assert!((carbon - 252.0).abs() < 1e-3, "expected 252.0 kgCO2e gross AABB est, got {carbon}");

        // 3. Model Warnings & Resolution Tracker (create duplicate overlapping column to trigger warning)
        let dup_col_req = serde_json::json!({
            "category": "Column",
            "x_m": 5.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 0.40, "width_y_m": 0.40, "height_z_m": 3.0
        })
        .to_string();
        let (st_dc, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&dup_col_req)).await;
        assert_eq!(st_dc, StatusCode::CREATED);

        let (st_mw, _, b_mw) = http_call(s.addr, Method::GET, "/api/studio/model-warnings", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mw, StatusCode::OK, "model warnings: {}", String::from_utf8_lossy(&b_mw));
        let mw_val: serde_json::Value = serde_json::from_slice(&b_mw).unwrap();
        assert!(mw_val["unresolved_count"].as_u64().unwrap_or(0) >= 1, "expected overlap warning: {mw_val}");
        let warn_key = mw_val["warnings"][0]["warning_key"].as_str().unwrap().to_string();

        let resolve_req = serde_json::json!({
            "warning_key": warn_key,
            "status": "resolved",
            "resolution_note": "Verified intentional composite column pair"
        })
        .to_string();
        let (st_rw, _, b_rw) = http_call(s.addr, Method::POST, "/api/studio/model-warnings", Some(&s.admin_tok), Some(&resolve_req)).await;
        assert_eq!(st_rw, StatusCode::CREATED, "resolve warning: {}", String::from_utf8_lossy(&b_rw));
        let rw_val: serde_json::Value = serde_json::from_slice(&b_rw).unwrap();
        assert_eq!(rw_val["summary"]["resolved_count"], 1);

        // 4. Structural Member Code Check (ACI 318-19 + Eurocode 2, Viewer allowed)
        let sc_req = serde_json::json!({
            "design_code": "both",
            "include_markdown": true
        })
        .to_string();
        let (st_sc, _, b_sc) =
            http_call(s.addr, Method::POST, "/api/studio/structural-code-check", Some(&s.viewer_tok), Some(&sc_req)).await;
        assert_eq!(st_sc, StatusCode::OK, "structural code check: {}", String::from_utf8_lossy(&b_sc));
        let sc_val: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
        assert!(!sc_val["report"]["beams"].as_array().unwrap().is_empty());
        assert!(!sc_val["report"]["columns"].as_array().unwrap().is_empty());
        assert!(sc_val["markdown"].as_str().unwrap_or("").contains("Structural"));

        // 5. MCP tools #81-#84 via HTTP JSON-RPC (tools/list == 84 + viewer RBAC + read-only structural check)
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 310, "method": "tools/list", "params": {} }).to_string();
        let (st_ml, _, b_ml) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st_ml, StatusCode::OK);
        let ml_val: serde_json::Value = serde_json::from_slice(&b_ml).unwrap();
        assert_eq!(ml_val["result"]["tools"].as_array().unwrap().len(), 128);

        // Viewer RBAC: HTTP 403 and MCP FORBIDDEN_ROLE on all 3 mutating Phase 31 endpoints/tools
        for (path, body) in
            [("/api/studio/phase-filters", &pf_req), ("/api/studio/materials", &mat_req), ("/api/studio/model-warnings", &resolve_req)]
        {
            let (st_v403, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(body)).await;
            assert_eq!(st_v403, StatusCode::FORBIDDEN, "expected 403 for Viewer POST {path}");
        }
        for (tool_name, args) in [
            ("revcraft_manage_phase_filters", serde_json::json!({ "action": "create", "kind": "filter", "name": "VFilter" })),
            (
                "revcraft_manage_materials",
                serde_json::json!({ "action": "create", "kind": "material", "name": "VMat", "material_class": "steel" }),
            ),
            (
                "revcraft_manage_model_warnings",
                serde_json::json!({ "action": "update", "warning_key": warn_key, "status": "acknowledged" }),
            ),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0", "id": 311, "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_mr, _, b_mr) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st_mr, StatusCode::OK);
            let mv: serde_json::Value = serde_json::from_slice(&b_mr).unwrap();
            assert_eq!(mv["result"]["isError"].as_bool(), Some(true));
            assert_eq!(mv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
        }

        // Unknown DTO field -> 422 on all 4 POST endpoints
        for (path, body) in [
            ("/api/studio/phase-filters", r#"{"kind":"filter","name":"U","bogus":1}"#),
            ("/api/studio/materials", r#"{"kind":"material","name":"U","material_class":"steel","bogus":1}"#),
            ("/api/studio/model-warnings", r#"{"warning_key":"k","status":"resolved","bogus":1}"#),
            ("/api/studio/structural-code-check", r#"{"design_code":"both","bogus":1}"#),
        ] {
            let (st_422, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY, "expected 422 unknown field on {path}");
        }

        // Undo/Redo across ALL 6 Phase 31 StudioCommand variants:
        // (1) ModelWarningStatusSet, (2) ElementMaterialAssigned, (3) MaterialCreated,
        // (4) FillPatternCreated, (5) ElementPhaseAssigned, (6) PhaseFilterCreated
        // Note: duplicate column Created sits between assign_mat and resolve_req, so we undo 7 steps & redo 7 steps
        for _ in 0..7 {
            let (st_u, _, _) = http_call(s.addr, Method::POST, "/api/studio/undo", Some(&s.admin_tok), None).await;
            assert_eq!(st_u, StatusCode::OK);
        }
        let (st_pf0, _, b_pf0) = http_call(s.addr, Method::GET, "/api/studio/phase-filters", Some(&s.viewer_tok), None).await;
        assert_eq!(st_pf0, StatusCode::OK);
        let pf0: serde_json::Value = serde_json::from_slice(&b_pf0).unwrap();
        assert_eq!(pf0["total_filters"], 0);
        assert_eq!(pf0["demolished_count"], 0);
        let (st_mat0, _, b_mat0) = http_call(s.addr, Method::GET, "/api/studio/materials", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mat0, StatusCode::OK);
        let mat0: serde_json::Value = serde_json::from_slice(&b_mat0).unwrap();
        assert_eq!(mat0["total_materials"], 0);
        assert_eq!(mat0["total_fill_patterns"], 0);
        assert_eq!(mat0["assigned_element_count"], 0);

        for _ in 0..7 {
            let (st_r, _, _) = http_call(s.addr, Method::POST, "/api/studio/redo", Some(&s.admin_tok), None).await;
            assert_eq!(st_r, StatusCode::OK);
        }
        let (st_mw_r, _, b_mw_r) = http_call(s.addr, Method::GET, "/api/studio/model-warnings", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mw_r, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_mw_r).unwrap()["resolved_count"], 1);

        // Negative validation tests (400 / 409) across all 4 Phase 31 modules:
        // - Unknown phase name -> 400
        let (st_bad_ph, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/phase-filters",
            Some(&s.admin_tok),
            Some(&serde_json::json!({ "kind": "assign", "element_id": wall_id, "phase_created": "BogusPhase" }).to_string()),
        )
        .await;
        assert_eq!(st_bad_ph, StatusCode::BAD_REQUEST, "expected 400 unknown phase name");

        // - phase_demolished precedes phase_created -> 400
        let (st_dem_pre, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/phase-filters",
            Some(&s.admin_tok),
            Some(
                &serde_json::json!({
                    "kind": "assign",
                    "element_id": wall_id,
                    "phase_created": "New Construction",
                    "phase_demolished": "Existing"
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st_dem_pre, StatusCode::BAD_REQUEST, "expected 400 phase_demolished < phase_created");

        // - Duplicate filter / fill pattern / material names -> 409
        for (path, body) in
            [("/api/studio/phase-filters", &pf_req), ("/api/studio/materials", &hatch_req), ("/api/studio/materials", &mat_req)]
        {
            let (st_dup, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st_dup, StatusCode::CONFLICT, "expected 409 duplicate on {path}");
        }

        // - Bad #RRGGBB hex & dangling cut_pattern_id / material_id / element_id -> 400
        for bad_mat in [
            r#"{"kind":"material","name":"BadHex","material_class":"steel","appearance_hex":"red"}"#,
            r#"{"kind":"material","name":"BadPat","material_class":"steel","cut_pattern_id":9999}"#,
            r#"{"kind":"assign","element_id":99999,"material_id":1}"#,
            r#"{"kind":"assign","element_id":1,"material_id":99999}"#,
        ] {
            let (st_bm, _, _) = http_call(s.addr, Method::POST, "/api/studio/materials", Some(&s.admin_tok), Some(bad_mat)).await;
            assert_eq!(st_bm, StatusCode::BAD_REQUEST, "expected 400 on {bad_mat}");
        }

        // - Unknown warning_key -> 400; invalid design_code -> 400
        let (st_ukw, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/model-warnings",
            Some(&s.admin_tok),
            Some(r#"{"warning_key":"nonexistent-key","status":"resolved"}"#),
        )
        .await;
        assert_eq!(st_ukw, StatusCode::BAD_REQUEST, "expected 400 on unknown warning_key");

        let (st_idc, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/structural-code-check",
            Some(&s.viewer_tok),
            Some(r#"{"design_code":"mars-code-2099"}"#),
        )
        .await;
        assert_eq!(st_idc, StatusCode::BAD_REQUEST, "expected 400 on invalid design_code");

        // Trigger additional warning detectors: identical_mark_collision, linked_model_level_drift, overloaded_electrical_circuit
        for id in [wall_id, beam_id] {
            let meta_req = serde_json::json!({ "mark": "DUP-M1" }).to_string();
            let (st_m, _, _) =
                http_call(s.addr, Method::PATCH, &format!("/api/studio/elements/{id}/meta"), Some(&s.admin_tok), Some(&meta_req)).await;
            assert_eq!(st_m, StatusCode::OK);
        }
        let drift_link = serde_json::json!({
            "name": "P31_Drift_Link",
            "source_path": "links/p31.ifc",
            "format": "ifc",
            "discipline": "mep",
            "monitored_levels": [{ "level_name": "Level 1", "elevation_m": 0.04 }]
        })
        .to_string();
        let (st_dl, _, _) = http_call(s.addr, Method::POST, "/api/studio/linked-models", Some(&s.admin_tok), Some(&drift_link)).await;
        assert_eq!(st_dl, StatusCode::CREATED);

        let overload_ckt = serde_json::json!({
            "panel_name": "LP-P31",
            "circuit_number": "1",
            "description": "Heavy Chiller",
            "voltage_v": 120.0,
            "phases": 1,
            "power_factor": 0.9,
            "apparent_load_va": 2200.0,
            "demand_factor": 1.0,
            "breaker_rating_a": 20.0,
            "wire_size_awg": "#12 AWG"
        })
        .to_string();
        let (st_oc, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/mep/electrical-circuits", Some(&s.admin_tok), Some(&overload_ckt)).await;
        assert_eq!(st_oc, StatusCode::OK);

        let (st_mw_all, _, b_mw_all) = http_call(s.addr, Method::GET, "/api/studio/model-warnings", Some(&s.viewer_tok), None).await;
        assert_eq!(st_mw_all, StatusCode::OK);
        let mw_all: serde_json::Value = serde_json::from_slice(&b_mw_all).unwrap();
        let codes: Vec<&str> = mw_all["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str()).collect();
        assert!(codes.contains(&"identical_mark_collision"), "expected identical_mark_collision in {codes:?}");
        assert!(codes.contains(&"linked_model_level_drift"), "expected linked_model_level_drift in {codes:?}");
        assert!(codes.contains(&"overloaded_electrical_circuit"), "expected overloaded_electrical_circuit in {codes:?}");

        // Discipline-accurate workset lock conflicts (409):
        // - Structure lock blocks phase/material assignment on Beam
        // - Architecture lock blocks filter/material/warning mutations
        let now_ws = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Structure", now_ws, 300).unwrap();
        let (st_str_409, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/materials",
            Some(&s.admin_tok),
            Some(&serde_json::json!({ "kind": "assign", "element_id": beam_id, "material_id": mat_id }).to_string()),
        )
        .await;
        assert_eq!(st_str_409, StatusCode::CONFLICT, "expected 409 Structure workset conflict on beam material assign");

        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now_ws, 300).unwrap();
        for (path, body) in [
            ("/api/studio/phase-filters", r#"{"kind":"filter","name":"LockedFilter"}"#),
            ("/api/studio/materials", r#"{"kind":"material","name":"LockedMat","material_class":"steel"}"#),
            ("/api/studio/model-warnings", &resolve_req),
        ] {
            let (st_409, _, _) = http_call(s.addr, Method::POST, path, Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st_409, StatusCode::CONFLICT, "expected 409 workset conflict on {path}");
        }
        let _ = col_id;
    }

    #[tokio::test]
    async fn phase32_mep_network_evm_fea_bem_e2e() {
        let s = spawn_test_studio().await;

        // Unauthenticated requests must fail with 401
        for path in ["/api/studio/mep/network-solve", "/api/studio/schedule/evm", "/api/studio/structural/fea", "/api/studio/energy/bem"] {
            let (st_401, _, _) = http_call(s.addr, Method::POST, path, None, Some("{}")).await;
            assert_eq!(st_401, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // 1. MEP Hydraulic (Todini-Pilati GGA) + ASHRAE Ch. 21 Duct Network Solver
        let mep_custom = serde_json::json!({
            "mode": "custom",
            "include_markdown": true,
            "pipe_network": {
                "nodes": [
                    { "id": "R1", "kind": { "Reservoir": { "fixed_head_m": 40.0 } } },
                    { "id": "J1", "kind": { "Junction": { "demand_m3_s": 0.005, "elevation_m": 5.0 } } },
                    { "id": "J2", "kind": { "Junction": { "demand_m3_s": 0.004, "elevation_m": 5.0 } } }
                ],
                "links": [
                    { "id": "P1", "from": "R1", "to": "J1", "kind": { "Pipe": { "length_m": 50.0, "diameter_m": 0.15, "roughness_m": 0.00015, "minor_loss_k": 1.0 } } },
                    { "id": "P2", "from": "J1", "to": "J2", "kind": { "Pipe": { "length_m": 40.0, "diameter_m": 0.10, "roughness_m": 0.00015, "minor_loss_k": 0.5 } } }
                ]
            },
            "duct_segments": [
                { "id": "MAIN-1", "parent": null, "is_main": true, "airflow_m3_s": 1.2, "length_m": 12.0, "sum_c": 0.5, "aspect_ratio": 1.5 },
                { "id": "BR-1", "parent": "MAIN-1", "is_main": false, "airflow_m3_s": 0.6, "length_m": 8.0, "sum_c": 1.2, "aspect_ratio": 1.5 },
                { "id": "BR-2", "parent": "MAIN-1", "is_main": false, "airflow_m3_s": 0.6, "length_m": 10.0, "sum_c": 1.5, "aspect_ratio": 1.5 }
            ]
        })
        .to_string();
        let (st_mep, _, b_mep) =
            http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(&mep_custom)).await;
        assert_eq!(st_mep, StatusCode::OK, "expected 200 on MEP network solve: {}", String::from_utf8_lossy(&b_mep));
        let mep_j: serde_json::Value = serde_json::from_slice(&b_mep).unwrap();
        assert_eq!(mep_j["bundle"]["pipe_network"]["converged"], true);
        assert_eq!(mep_j["bundle"]["duct_sizing"]["segments"].as_array().unwrap().len(), 3);
        assert!(mep_j["bundle"]["duct_sizing"]["fan_static_pressure_pa"].as_f64().unwrap() > 25.0);
        assert!(mep_j["markdown"].as_str().unwrap().contains("MEP"));

        // Negative MEP validation: zero-reservoir -> 400, negative head -> 400, unknown field -> 422
        let bad_no_res = serde_json::json!({
            "mode": "custom",
            "pipe_network": {
                "nodes": [
                    { "id": "J1", "kind": { "Junction": { "demand_m3_s": 0.005, "elevation_m": 0.0 } } },
                    { "id": "J2", "kind": { "Junction": { "demand_m3_s": 0.005, "elevation_m": 0.0 } } }
                ],
                "links": [
                    { "id": "P1", "from": "J1", "to": "J2", "kind": { "Pipe": { "length_m": 10.0, "diameter_m": 0.1, "roughness_m": 0.00015, "minor_loss_k": 0.0 } } }
                ]
            }
        })
        .to_string();
        let (st_mep_400, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(&bad_no_res)).await;
        assert_eq!(st_mep_400, StatusCode::BAD_REQUEST);
        let (st_mep_head, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(r#"{"reservoir_head_m": -5.0}"#))
                .await;
        assert_eq!(st_mep_head, StatusCode::BAD_REQUEST);
        let (st_mep_422, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(r#"{"unknown_field": 1}"#)).await;
        assert_eq!(st_mep_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 2. 4D/5D Earned Value Management (EVM) & Cashflow S-Curve
        let evm_custom = serde_json::json!({
            "project_name": "Phase32 Tower",
            "include_markdown": true,
            "data_date": 10.0,
            "activities": [
                { "id": "A1", "name": "Foundations", "csi_code": "03", "duration_days": 10.0, "budget_cost": 100000.0, "is_milestone": false, "assigned_element_ids": [] },
                { "id": "A2", "name": "Superstructure", "csi_code": "03", "duration_days": 20.0, "budget_cost": 300000.0, "is_milestone": false, "assigned_element_ids": [] },
                { "id": "A3", "name": "Envelope", "csi_code": "07", "duration_days": 10.0, "budget_cost": 100000.0, "is_milestone": false, "assigned_element_ids": [] }
            ],
            "dependencies": [
                { "predecessor": "A1", "successor": "A2", "dep_type": "FinishStart", "lag_days": 0.0 },
                { "predecessor": "A2", "successor": "A3", "dep_type": "FinishStart", "lag_days": 0.0 }
            ],
            "progress": [
                { "id": "A1", "actual_pct": 0.8, "actual_cost": 90000.0 }
            ]
        })
        .to_string();
        let (st_evm, _, b_evm) = http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(&evm_custom)).await;
        assert_eq!(st_evm, StatusCode::OK, "expected 200 on EVM schedule: {}", String::from_utf8_lossy(&b_evm));
        let evm_j: serde_json::Value = serde_json::from_slice(&b_evm).unwrap();
        assert!((evm_j["report"]["project_duration_days"].as_f64().unwrap() - 40.0).abs() < 1e-6);
        assert!((evm_j["report"]["evm"]["bac"].as_f64().unwrap() - 500000.0).abs() < 1e-3);
        assert!((evm_j["report"]["evm"]["ev"].as_f64().unwrap() - 80000.0).abs() < 1e-3);
        assert!((evm_j["report"]["evm"]["spi"].as_f64().unwrap() - 0.8).abs() < 1e-3);
        assert!(evm_j["markdown"].as_str().unwrap().contains("Phase32 Tower"));

        // Negative EVM: cycle -> 400, bad cci -> 400, bad actual_pct -> 400, unknown field -> 422
        let evm_cycle = serde_json::json!({
            "activities": [
                { "id": "A1", "name": "One", "csi_code": "03", "duration_days": 5.0, "budget_cost": 1000.0, "is_milestone": false, "assigned_element_ids": [] },
                { "id": "A2", "name": "Two", "csi_code": "03", "duration_days": 5.0, "budget_cost": 1000.0, "is_milestone": false, "assigned_element_ids": [] }
            ],
            "dependencies": [
                { "predecessor": "A1", "successor": "A2", "dep_type": "FinishStart", "lag_days": 0.0 },
                { "predecessor": "A2", "successor": "A1", "dep_type": "FinishStart", "lag_days": 0.0 }
            ]
        })
        .to_string();
        let (st_cyc, _, _) = http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(&evm_cycle)).await;
        assert_eq!(st_cyc, StatusCode::BAD_REQUEST);
        let (st_cci, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(r#"{"cci": 0.0}"#)).await;
        assert_eq!(st_cci, StatusCode::BAD_REQUEST);
        let (st_evm_422, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(r#"{"bad_key": true}"#)).await;
        assert_eq!(st_evm_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 3. Structural FEA Portal Frame / P-Delta / Modal Solver
        // Author a grounded 1x1x1 structural framing bay (columns + beams + foundations)
        let bay_req = serde_json::json!({
            "origin_m": [0.0, 0.0],
            "bays_x": 1,
            "bays_y": 1,
            "bay_spacing_x_m": 6.0,
            "bay_spacing_y_m": 6.0,
            "story_count": 1,
            "story_height_m": 3.6,
            "column_width_m": 0.45,
            "column_depth_m": 0.45,
            "beam_width_m": 0.30,
            "beam_depth_m": 0.55,
            "include_slabs": false,
            "include_foundations": true,
            "name": "Phase32 Portal Frame"
        })
        .to_string();
        let (st_bay, _, b_bay) =
            http_call(s.addr, Method::POST, "/api/studio/structural/framing-bays", Some(&s.admin_tok), Some(&bay_req)).await;
        assert_eq!(st_bay, StatusCode::CREATED, "framing bay failed: {}", String::from_utf8_lossy(&b_bay));
        let bay_j: serde_json::Value = serde_json::from_slice(&b_bay).unwrap();
        let mut frame_ids: Vec<u32> = Vec::new();
        for key in ["column_ids", "beam_ids", "foundation_ids"] {
            if let Some(arr) = bay_j[key].as_array() {
                for v in arr {
                    frame_ids.push(v.as_u64().unwrap() as u32);
                }
            }
        }
        assert!(!frame_ids.is_empty());

        let fea_req = serde_json::json!({
            "element_ids": frame_ids,
            "saf_snap_tol_m": 0.6,
            "saf_support_type": "Rigid",
            "beam_udl_kn_m": 20.0,
            "self_weight_factor": 1.2,
            "p_delta": true,
            "modal_modes": 2,
            "lateral_x_kn": 25.0,
            "include_surface_members": false,
            "include_markdown": true
        })
        .to_string();
        let (st_fea, _, b_fea) = http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(&fea_req)).await;
        assert_eq!(st_fea, StatusCode::OK, "expected 200 on structural FEA: {}", String::from_utf8_lossy(&b_fea));
        let fea_j: serde_json::Value = serde_json::from_slice(&b_fea).unwrap();
        assert!(!fea_j["report"]["members"].as_array().unwrap().is_empty());
        assert!(fea_j["report"]["p_delta"]["converged"].as_bool().unwrap());
        assert!(!fea_j["report"]["modes"].as_array().unwrap().is_empty());
        assert!(fea_j["markdown"].as_str().unwrap().contains("FEA"));

        // Negative FEA: invalid support type -> 400, modal_modes > 16 -> 400, empty element_ids -> 400, missing element_id -> 404, unknown field -> 422
        let (st_fea_empty, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(r#"{"element_ids": []}"#)).await;
        assert_eq!(st_fea_empty, StatusCode::BAD_REQUEST);
        let (st_fea_404, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(r#"{"element_ids": [9999999]}"#)).await;
        assert_eq!(st_fea_404, StatusCode::NOT_FOUND);
        let (st_fea_sup, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(r#"{"saf_support_type": "Floating"}"#))
                .await;
        assert_eq!(st_fea_sup, StatusCode::BAD_REQUEST);
        let (st_fea_mod, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(r#"{"modal_modes": 99}"#)).await;
        assert_eq!(st_fea_mod, StatusCode::BAD_REQUEST);
        let (st_fea_422, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(r#"{"unknown_fea": 1}"#)).await;
        assert_eq!(st_fea_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 4. Daylight (BRE Split-Flux) & ISO 13790 / NYCECC 2020 Thermal Balance BEM
        let bem_req = serde_json::json!({
            "preset": "nycecc_2020_zone4a",
            "include_markdown": true,
            "daylight_rooms": [
                {
                    "room_name": "Studio Office 101",
                    "width_m": 6.0,
                    "depth_m": 4.0,
                    "height_m": 3.0,
                    "r_ceiling": 0.70,
                    "r_wall": 0.50,
                    "r_floor": 0.20,
                    "windows": [
                        { "net_area_m2": 3.6, "t_vis": 0.72, "sky_angle_deg": 85.0, "maintenance_factor": 0.85, "reflectance": 0.15 }
                    ]
                }
            ]
        })
        .to_string();
        let (st_bem, _, b_bem) = http_call(s.addr, Method::POST, "/api/studio/energy/bem", Some(&s.viewer_tok), Some(&bem_req)).await;
        assert_eq!(st_bem, StatusCode::OK, "expected 200 on BEM & daylight: {}", String::from_utf8_lossy(&b_bem));
        let bem_j: serde_json::Value = serde_json::from_slice(&b_bem).unwrap();
        assert_eq!(bem_j["report"]["monthly"].as_array().unwrap().len(), 12);
        assert_eq!(bem_j["custom_daylight_rooms"].as_array().unwrap().len(), 1);
        assert!(bem_j["custom_daylight_rooms"][0]["df_avg_pct"].as_f64().unwrap() > 1.5);
        assert!(bem_j["markdown"].as_str().unwrap().contains("ISO 13790"));

        // Negative BEM: unsupported preset -> 400, bad t_vis -> 400, unknown field -> 422
        let (st_bem_pre, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/energy/bem", Some(&s.viewer_tok), Some(r#"{"preset": "mars_zone99"}"#)).await;
        assert_eq!(st_bem_pre, StatusCode::BAD_REQUEST);
        let (st_bem_422, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/energy/bem", Some(&s.viewer_tok), Some(r#"{"unknown_bem": 1}"#)).await;
        assert_eq!(st_bem_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 5. MCP tools #85-#88 (88 total) accessible to Viewer (read-only analysis tools)
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string();
        let (st_list, _, b_list) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st_list, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&b_list).unwrap();
        assert_eq!(list_j["result"]["tools"].as_array().unwrap().len(), 128);

        for (id, tool_name, args) in [
            (2, "revcraft_solve_mep_network", serde_json::json!({ "mode": "model", "reservoir_head_m": 35.0 })),
            (3, "revcraft_run_4d_evm_schedule", serde_json::json!({ "cci": 1.0 })),
            (
                4,
                "revcraft_run_structural_fea",
                serde_json::json!({ "element_ids": frame_ids, "saf_snap_tol_m": 0.6, "beam_udl_kn_m": 15.0, "include_surface_members": false }),
            ),
            (5, "revcraft_run_bem_daylight", serde_json::json!({ "preset": "ashrae_90_1_zone4a" })),
        ] {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            })
            .to_string();
            let (st_t, _, b_t) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st_t, StatusCode::OK, "MCP {tool_name} failed: {}", String::from_utf8_lossy(&b_t));
            let tj: serde_json::Value = serde_json::from_slice(&b_t).unwrap();
            assert!(tj["result"]["isError"].is_null() || tj["result"]["isError"] == false, "MCP {tool_name} error: {tj}");
        }

        // 6. Round 2 RBAC (403 outsider + wrong-scope) across all 4 REST routes & 4 MCP tools
        for path in ["/api/studio/mep/network-solve", "/api/studio/schedule/evm", "/api/studio/structural/fea", "/api/studio/energy/bem"] {
            for bad_tok in [&s.outsider_tok, &s.wrong_scope_tok] {
                let (st_forb, _, b_forb) = http_call(s.addr, Method::POST, path, Some(bad_tok), Some("{}")).await;
                assert_eq!(st_forb, StatusCode::FORBIDDEN, "expected 403 on {path}");
                assert!(!b_forb.is_empty(), "expected non-empty 403 body on {path}");
            }
        }
        for (id, tool_name) in [
            (10, "revcraft_solve_mep_network"),
            (11, "revcraft_run_4d_evm_schedule"),
            (12, "revcraft_run_structural_fea"),
            (13, "revcraft_run_bem_daylight"),
        ] {
            // Outsider -> 403 on MCP
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": {} }
            })
            .to_string();
            let (st_forb, _, _) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.outsider_tok), Some(&rpc)).await;
            assert_eq!(st_forb, StatusCode::FORBIDDEN, "expected 403 on MCP {tool_name} for outsider");

            // Unknown argument -> structured UNKNOWN_FIELD MCP error
            let bad_rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id + 100,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "bogus_key": 123 } }
            })
            .to_string();
            let (st_unk, _, b_unk) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&bad_rpc)).await;
            assert_eq!(st_unk, StatusCode::OK);
            let unk_j: serde_json::Value = serde_json::from_slice(&b_unk).unwrap();
            assert_eq!(unk_j["result"]["isError"], serde_json::json!(true), "expected isError on {tool_name}: {unk_j}");
            assert_eq!(unk_j["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");
        }

        // 7. Round 2 symmetric HTTP modes, physics assertions, and negative boundary matrix
        // 7a. MEP: model mode over HTTP, conflicting mode='model' + custom -> 400, invalid mode -> 400, nested unknown field -> 422, negative length -> 400
        let (st_mep_mod, _, b_mep_mod) =
            http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(r#"{"mode": "model"}"#)).await;
        assert_eq!(st_mep_mod, StatusCode::OK);
        let mep_mod_j: serde_json::Value = serde_json::from_slice(&b_mep_mod).unwrap();
        assert_eq!(mep_mod_j["mode"], "model");
        assert!(mep_mod_j["markdown"].is_null());

        for (payload, expected) in [
            (r#"{"mode": "bogus"}"#, StatusCode::BAD_REQUEST),
            (
                r#"{"mode": "model", "duct_segments": [{"id":"D1","parent":null,"is_main":true,"airflow_m3_s":0.5,"length_m":5.0,"sum_c":0.5,"aspect_ratio":1.5}]}"#,
                StatusCode::BAD_REQUEST,
            ),
            (
                r#"{"mode": "custom", "duct_segments": [{"id":"D1","parent":null,"is_main":true,"airflow_m3_s":-0.5,"length_m":5.0,"sum_c":0.5,"aspect_ratio":1.5}]}"#,
                StatusCode::BAD_REQUEST,
            ),
            (
                r#"{"mode": "custom", "duct_segments": [{"id":"D1","parent":null,"is_main":true,"airflow_m3_s":0.5,"length_m":5.0,"sum_c":0.5,"aspect_ratio":1.5,"extra_nested":1}]}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/network-solve", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, expected, "MEP payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
            assert!(!body.is_empty());
        }

        // 7b. EVM: model-synthesized mode over HTTP, stronger CPI/AC/EAC checks, conflicting deps without activities -> 400, duplicate & unknown progress.id -> 400, bad bounds -> 400
        let (st_evm_mod, _, b_evm_mod) =
            http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(r#"{"cci": 1.1}"#)).await;
        assert_eq!(st_evm_mod, StatusCode::OK);
        let evm_mod_j: serde_json::Value = serde_json::from_slice(&b_evm_mod).unwrap();
        assert_eq!(evm_mod_j["source"], "model_synthesized");
        assert!(evm_mod_j["markdown"].is_null());
        assert!(evm_j["report"]["evm"]["ac"].as_f64().unwrap() > 89_999.0);
        assert!(evm_j["report"]["evm"]["cpi"].as_f64().unwrap().is_finite());
        assert!(evm_j["report"]["evm"]["eac_cpi"].as_f64().unwrap().is_finite());

        for payload in [
            r#"{"dependencies": [{"predecessor":"A1","successor":"A2","dep_type":"FinishStart","lag_days":0.0}]}"#,
            r#"{"data_date": -1.0}"#,
            r#"{"progress": [{"id":"A1","actual_pct":1.5,"actual_cost":100.0}]}"#,
            r#"{"progress": [{"id":"A1","actual_pct":0.5,"actual_cost":-10.0}]}"#,
            r#"{"progress": [{"id":"A1","actual_pct":0.5,"actual_cost":10.0},{"id":"A1","actual_pct":0.6,"actual_cost":20.0}]}"#,
            r#"{"progress": [{"id":"DOES_NOT_EXIST","actual_pct":0.5,"actual_cost":10.0}]}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/schedule/evm", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "EVM payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
            assert!(!body.is_empty());
        }

        // 7c. FEA: Pinned support mode, stronger modal/equilibrium assertions, singular full showcase -> 400, bad bounds -> 400
        assert!(fea_j["report"]["total_vertical_reaction_kn"].as_f64().unwrap() > 0.0);
        assert!(fea_j["report"]["modes"][0]["freq_hz"].as_f64().unwrap() > 0.0);
        let fea_pinned = serde_json::json!({
            "element_ids": frame_ids,
            "saf_snap_tol_m": 0.6,
            "saf_support_type": "Pinned",
            "beam_udl_kn_m": 15.0,
            "include_surface_members": false,
            "include_markdown": false
        })
        .to_string();
        let (st_pin, _, b_pin) =
            http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(&fea_pinned)).await;
        assert_eq!(st_pin, StatusCode::OK, "FEA Pinned failed: {}", String::from_utf8_lossy(&b_pin));
        let pin_j: serde_json::Value = serde_json::from_slice(&b_pin).unwrap();
        assert!(pin_j["markdown"].is_null());
        // Full showcase has floating clash-demo beam #2010 -> singular mechanism -> 400
        let (st_sing, _, b_sing) = http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some("{}")).await;
        assert_eq!(st_sing, StatusCode::BAD_REQUEST);
        assert!(!b_sing.is_empty());
        for payload in [
            r#"{"beam_udl_kn_m": -5.0}"#,
            r#"{"story_drift_limit": 0.0}"#,
            r#"{"nodal_loads": [{"node":"","force_kn":[0,0,0],"moment_kn_m":[0,0,0]}]}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/structural/fea", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "FEA payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
            assert!(!body.is_empty());
        }

        // 7d. BEM & Daylight: ASHRAE 90.1 HTTP preset, physical upper bound on DF, empty preset -> 400, bad t_vis / sky_angle / oversized window -> 400
        let df_val = bem_j["custom_daylight_rooms"][0]["df_avg_pct"].as_f64().unwrap();
        assert!(df_val > 1.5 && df_val <= 100.0);
        let (st_ash, _, b_ash) =
            http_call(s.addr, Method::POST, "/api/studio/energy/bem", Some(&s.viewer_tok), Some(r#"{"preset": "ashrae_90_1_zone4a"}"#))
                .await;
        assert_eq!(st_ash, StatusCode::OK);
        let ash_j: serde_json::Value = serde_json::from_slice(&b_ash).unwrap();
        assert_eq!(ash_j["preset"], "Ashrae901Zone4A");
        assert!(ash_j["markdown"].is_null());

        for payload in [
            r#"{"preset": ""}"#,
            r#"{"daylight_rooms": [{"room_name":"","width_m":5,"depth_m":4,"height_m":3,"r_ceiling":0.7,"r_wall":0.5,"r_floor":0.2,"windows":[]}]}"#,
            r#"{"daylight_rooms": [{"room_name":"R1","width_m":5,"depth_m":4,"height_m":3,"r_ceiling":0.7,"r_wall":0.5,"r_floor":0.2,"windows":[{"net_area_m2":2.0,"t_vis":1.5,"sky_angle_deg":80,"maintenance_factor":0.8,"reflectance":0.1}]}]}"#,
            r#"{"daylight_rooms": [{"room_name":"R1","width_m":5,"depth_m":4,"height_m":3,"r_ceiling":0.7,"r_wall":0.5,"r_floor":0.2,"windows":[{"net_area_m2":2.0,"t_vis":0.7,"sky_angle_deg":95,"maintenance_factor":0.8,"reflectance":0.1}]}]}"#,
            r#"{"daylight_rooms": [{"room_name":"Tiny","width_m":2,"depth_m":2,"height_m":2,"r_ceiling":0.7,"r_wall":0.5,"r_floor":0.2,"windows":[{"net_area_m2":20.0,"t_vis":0.7,"sky_angle_deg":80,"maintenance_factor":0.8,"reflectance":0.1}]}]}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/energy/bem", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "BEM payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
            assert!(!body.is_empty());
        }
    }

    #[tokio::test]
    async fn phase33_pointcloud_acoustics_bbs_saf_e2e() {
        let s = spawn_test_studio().await;

        // 1. Point Cloud Scan-to-BIM RANSAC & USIBD LOA Audit (synthetic 10x10 floor + vertical wall ASCII XYZ)
        let mut xyz = String::new();
        for ix in 0..10 {
            for iy in 0..10 {
                let x = f64::from(ix) * 0.5;
                let y = f64::from(iy) * 0.5;
                xyz.push_str(&format!("{x:.3} {y:.3} 0.000\n"));
            }
        }
        for ix in 0..10 {
            for iz in 1..7 {
                let x = f64::from(ix) * 0.5;
                let z = f64::from(iz) * 0.5;
                xyz.push_str(&format!("{x:.3} 0.000 {z:.3}\n"));
            }
        }
        let pc_body = serde_json::json!({
            "ascii_xyz": xyz,
            "voxel_size_m": 0.1,
            "dist_threshold_m": 0.02,
            "min_inliers": 20,
            "max_planes": 4,
            "tolerance_mm": 15.0,
            "include_markdown": true
        })
        .to_string();
        let (st_pc, _, b_pc) = http_call(s.addr, Method::POST, "/api/studio/pointcloud/analyze", Some(&s.viewer_tok), Some(&pc_body)).await;
        assert_eq!(st_pc, StatusCode::OK, "pointcloud analyze failed: {}", String::from_utf8_lossy(&b_pc));
        let pc_j: serde_json::Value = serde_json::from_slice(&b_pc).unwrap();
        assert_eq!(pc_j["format"], "ascii_xyz");
        assert!(pc_j["report"]["raw_point_count"].as_u64().unwrap() >= 160);
        assert!(!pc_j["report"]["planes"].as_array().unwrap().is_empty());
        assert!(pc_j["report"]["usibd_loa"].as_str().unwrap().contains("LOA"));
        assert!(pc_j["markdown"].as_str().unwrap().contains("Scan-to-BIM"));

        // 1b. Minimal valid ASPRS LAS 1.2 binary buffer via las_base64 (happy path)
        let mut las = vec![0u8; 227 + 20 * 20];
        las[0..4].copy_from_slice(b"LASF");
        las[24] = 1; // version major
        las[25] = 2; // version minor
        las[94..96].copy_from_slice(&227u16.to_le_bytes()); // header size
        las[96..100].copy_from_slice(&227u32.to_le_bytes()); // offset to point data
        las[104] = 0; // point data record format 0
        las[105..107].copy_from_slice(&20u16.to_le_bytes()); // point record length
        las[107..111].copy_from_slice(&20u32.to_le_bytes()); // legacy number of point records
        las[131..139].copy_from_slice(&0.001f64.to_le_bytes()); // x scale
        las[139..147].copy_from_slice(&0.001f64.to_le_bytes()); // y scale
        las[147..155].copy_from_slice(&0.001f64.to_le_bytes()); // z scale
        for i in 0..20i32 {
            let off = 227 + (i as usize) * 20;
            let xi = (i % 5) * 500;
            let yi = (i / 5) * 500;
            las[off..off + 4].copy_from_slice(&xi.to_le_bytes());
            las[off + 4..off + 8].copy_from_slice(&yi.to_le_bytes());
            las[off + 8..off + 12].copy_from_slice(&0i32.to_le_bytes());
        }
        let las_b64 = {
            const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for c in las.chunks(3) {
                let n = (u32::from(c[0]) << 16)
                    | (if c.len() > 1 { u32::from(c[1]) << 8 } else { 0 })
                    | (if c.len() > 2 { u32::from(c[2]) } else { 0 });
                out.push(TBL[((n >> 18) & 0x3F) as usize] as char);
                out.push(TBL[((n >> 12) & 0x3F) as usize] as char);
                out.push(if c.len() > 1 { TBL[((n >> 6) & 0x3F) as usize] as char } else { '=' });
                out.push(if c.len() > 2 { TBL[(n & 0x3F) as usize] as char } else { '=' });
            }
            out
        };
        let (st_las, _, b_las) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/pointcloud/analyze",
            Some(&s.viewer_tok),
            Some(&serde_json::json!({ "las_base64": las_b64, "min_inliers": 5 }).to_string()),
        )
        .await;
        assert_eq!(st_las, StatusCode::OK, "LAS 1.2 happy path failed: {}", String::from_utf8_lossy(&b_las));
        let las_j: serde_json::Value = serde_json::from_slice(&b_las).unwrap();
        assert_eq!(las_j["format"], "las_base64");
        assert_eq!(las_j["report"]["raw_point_count"], 20);

        // 2. Room Acoustics RT60 (Sabine & Eyring-Norris) + IEC 60268-16 STI
        let ac_body = serde_json::json!({
            "mode": "custom",
            "use_type": "classroom",
            "background_noise_dba": 35.0,
            "speech_level_dba": 65.0,
            "rooms": [{
                "name": "Lecture Room 101",
                "volume_m3": 240.0,
                "surfaces": [
                    { "name": "Acoustic Ceiling", "area_m2": 80.0, "material": "acoustic_tile" },
                    { "name": "Carpet Floor", "area_m2": 80.0, "material": "carpet" },
                    { "name": "Gypsum Walls", "area_m2": 90.0, "material": "gypsum" },
                    { "name": "Window Glazing", "area_m2": 18.0, "material": "glass" }
                ]
            }],
            "include_markdown": true
        })
        .to_string();
        let (st_ac, _, b_ac) = http_call(s.addr, Method::POST, "/api/studio/acoustics/rt60", Some(&s.viewer_tok), Some(&ac_body)).await;
        assert_eq!(st_ac, StatusCode::OK, "acoustics rt60 failed: {}", String::from_utf8_lossy(&b_ac));
        let ac_j: serde_json::Value = serde_json::from_slice(&b_ac).unwrap();
        assert_eq!(ac_j["mode"], "custom");
        assert_eq!(ac_j["rooms"].as_array().unwrap().len(), 1);
        let r0 = &ac_j["rooms"][0];
        let rt60_mid = r0["rt60_mid_s"].as_f64().unwrap();
        assert!(rt60_mid > 0.1 && rt60_mid < 2.0, "unexpected rt60_mid_s={rt60_mid}");
        let sti = r0["sti"].as_f64().unwrap();
        assert!(sti > 0.45 && sti <= 1.0, "unexpected sti={sti}");
        assert_eq!(r0["bands"].as_array().unwrap().len(), 6);
        assert!(ac_j["markdown"].as_str().unwrap().contains("Lecture Room 101"));

        // Model-derived Room Acoustics mode: default allow_baseline_fallback=false vs true
        let (st_ac_m, _, b_ac_m) =
            http_call(s.addr, Method::POST, "/api/studio/acoustics/rt60", Some(&s.viewer_tok), Some(r#"{"use_type":"open_office"}"#)).await;
        assert_eq!(st_ac_m, StatusCode::OK, "acoustics model mode failed: {}", String::from_utf8_lossy(&b_ac_m));
        let ac_m_j: serde_json::Value = serde_json::from_slice(&b_ac_m).unwrap();
        assert_eq!(ac_m_j["mode"], "model");
        assert!(ac_m_j["markdown"].is_null());
        if ac_m_j["rooms"].as_array().unwrap().is_empty() {
            assert!(!ac_m_j["warnings"].as_array().unwrap().is_empty(), "empty model rooms must emit warning");
            let (st_ac_fb, _, b_ac_fb) = http_call(
                s.addr,
                Method::POST,
                "/api/studio/acoustics/rt60",
                Some(&s.viewer_tok),
                Some(r#"{"use_type":"open_office","allow_baseline_fallback":true}"#),
            )
            .await;
            assert_eq!(st_ac_fb, StatusCode::OK);
            let ac_fb_j: serde_json::Value = serde_json::from_slice(&b_ac_fb).unwrap();
            assert_eq!(ac_fb_j["rooms"].as_array().unwrap().len(), 1);
            assert_eq!(ac_fb_j["rooms"][0]["is_synthetic"], true);
            assert!(!ac_fb_j["warnings"].as_array().unwrap().is_empty());
        } else {
            assert_eq!(ac_m_j["rooms"][0]["is_synthetic"], false);
        }

        // 2b. Custom alpha_bands + Sabine vs Eyring-Norris formula selection + ANSI S12.60 fail case + STI monotonicity + Markdown escaping
        let ac_phys_body = serde_json::json!({
            "mode": "custom",
            "use_type": "classroom",
            "background_noise_dba": 35.0,
            "speech_level_dba": 65.0,
            "rooms": [
                {
                    "name": "Reverb | Hall\nB",
                    "volume_m3": 200.0,
                    "surfaces": [
                        { "name": "Bare Concrete", "area_m2": 220.0, "alpha_bands": [0.05, 0.05, 0.05, 0.05, 0.05, 0.05] }
                    ]
                },
                {
                    "name": "Treated Studio",
                    "volume_m3": 200.0,
                    "surfaces": [
                        { "name": "Absorptive Shell", "area_m2": 220.0, "alpha_bands": [0.50, 0.50, 0.50, 0.50, 0.50, 0.50] }
                    ]
                }
            ],
            "include_markdown": true
        })
        .to_string();
        let (st_phys, _, b_phys) =
            http_call(s.addr, Method::POST, "/api/studio/acoustics/rt60", Some(&s.viewer_tok), Some(&ac_phys_body)).await;
        assert_eq!(st_phys, StatusCode::OK, "acoustics physics test failed: {}", String::from_utf8_lossy(&b_phys));
        let phys_j: serde_json::Value = serde_json::from_slice(&b_phys).unwrap();
        let r_reverb = &phys_j["rooms"][0];
        let r_treated = &phys_j["rooms"][1];
        assert_eq!(r_reverb["bands"][2]["formula_used"], "Sabine");
        assert_eq!(r_treated["bands"][2]["formula_used"], "Eyring-Norris");
        assert_eq!(r_reverb["compliant"], false, "bare concrete classroom must fail ANSI/ASA S12.60");
        assert!(r_reverb["recommendation"].as_str().unwrap().contains("Excessive reverberation"));
        assert!(
            r_treated["sti"].as_f64().unwrap() > r_reverb["sti"].as_f64().unwrap(),
            "treated room must have strictly higher STI than reverberant concrete room"
        );
        // Verify Sabine 500 Hz & 1000 Hz RT60 match 0.161 * V / (S*alpha + 4m*V) within 1e-4
        let expected_sabine_500 = 0.161 * 200.0 / (220.0 * 0.05);
        let expected_sabine_1000 = 0.161 * 200.0 / (220.0 * 0.05 + 0.003 * 200.0);
        assert!((r_reverb["bands"][2]["sabine_rt60_s"].as_f64().unwrap() - expected_sabine_500).abs() < 1e-4);
        assert!((r_reverb["bands"][3]["sabine_rt60_s"].as_f64().unwrap() - expected_sabine_1000).abs() < 1e-4);
        assert!(phys_j["markdown"].as_str().unwrap().contains(r"Reverb \| Hall B"));

        // 3. BS 8666:2020 Bar Bending Schedule (BBS) & Steel Mass Takeoff
        let (st_bbs, _, b_bbs) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/structural/bbs",
            Some(&s.viewer_tok),
            Some(r#"{"rounding_mode":"ceil25","strict_bs8666":true,"include_csv":true,"include_markdown":true}"#),
        )
        .await;
        assert_eq!(st_bbs, StatusCode::OK, "BBS failed: {}", String::from_utf8_lossy(&b_bbs));
        let bbs_j: serde_json::Value = serde_json::from_slice(&b_bbs).unwrap();
        assert_eq!(bbs_j["rounding_mode"], "ceil25");
        assert_eq!(bbs_j["strict_bs8666"], true);
        assert!(bbs_j["row_count"].as_u64().unwrap() >= 2);
        assert!(bbs_j["total_mass_kg"].as_f64().unwrap() > 10.0);
        assert!(bbs_j["csv"].as_str().unwrap().contains("BarMark"));
        assert!(bbs_j["markdown"].as_str().unwrap().contains("BS 8666:2020"));

        // 3b. Positive element_ids subset filtering on BBS
        let first_el_id = {
            let (st_m, _, b_m) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.viewer_tok), None).await;
            assert_eq!(st_m, StatusCode::OK);
            let mj: serde_json::Value = serde_json::from_slice(&b_m).unwrap();
            mj["elements"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| {
                    let s = format!("{} {}", e["kind"].as_str().unwrap_or(""), e["category"].as_str().unwrap_or("")).to_ascii_lowercase();
                    s.contains("column") || s.contains("beam") || s.contains("foundation") || s.contains("footing")
                })
                .expect("test studio scene must contain at least one column/beam/foundation")["id"]
                .as_u64()
                .unwrap() as u32
        };
        let (st_bbs_sub, _, b_bbs_sub) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/structural/bbs",
            Some(&s.viewer_tok),
            Some(&serde_json::json!({ "element_ids": [first_el_id] }).to_string()),
        )
        .await;
        assert_eq!(st_bbs_sub, StatusCode::OK, "BBS subset filter failed: {}", String::from_utf8_lossy(&b_bbs_sub));
        let bbs_sub_j: serde_json::Value = serde_json::from_slice(&b_bbs_sub).unwrap();
        assert!(bbs_sub_j["row_count"].as_u64().unwrap() > 0, "BBS subset must include rows for selected structural element");
        assert!(bbs_sub_j["row_count"].as_u64().unwrap() < bbs_j["row_count"].as_u64().unwrap());
        assert!(bbs_sub_j["total_mass_kg"].as_f64().unwrap() < bbs_j["total_mass_kg"].as_f64().unwrap());

        // 4. SAF v2.1.0 8-Sheet Structural Analytical .xlsx Export
        let (st_saf, _, b_saf) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/structural/saf-export",
            Some(&s.viewer_tok),
            Some(r#"{"saf_snap_tol_m":0.25,"saf_support_type":"Rigid","include_surface_members":true,"include_xlsx_base64":true,"include_markdown":true}"#),
        )
        .await;
        assert_eq!(st_saf, StatusCode::OK, "SAF export failed: {}", String::from_utf8_lossy(&b_saf));
        let saf_j: serde_json::Value = serde_json::from_slice(&b_saf).unwrap();
        assert_eq!(saf_j["sheet_count"], 8);
        assert!(saf_j["node_count"].as_u64().unwrap() >= 2);
        assert!(saf_j["xlsx_byte_len"].as_u64().unwrap() > 500);
        let b64 = saf_j["xlsx_base64"].as_str().unwrap();
        assert!(b64.starts_with("UEsDB"), "XLSX base64 must start with ZIP magic PK\\x03\\x04 (UEsDB), got: {}", &b64[..b64.len().min(12)]);
        assert!(saf_j["markdown"].as_str().unwrap().contains("SAF"));

        // 4b. SAF HTTP include_surface_members: false + positive element_ids subset filter
        let (st_saf_ns, _, b_saf_ns) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/structural/saf-export",
            Some(&s.viewer_tok),
            Some(
                &serde_json::json!({
                    "include_surface_members": false,
                    "include_xlsx_base64": false,
                    "element_ids": [first_el_id]
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st_saf_ns, StatusCode::OK, "SAF subset/no-surface failed: {}", String::from_utf8_lossy(&b_saf_ns));
        let saf_ns_j: serde_json::Value = serde_json::from_slice(&b_saf_ns).unwrap();
        assert_eq!(saf_ns_j["surface_member_count"], 0);
        assert!(saf_ns_j["xlsx_base64"].is_null());

        // 5a. MCP tools/list exposes all 4 Phase 33 tools (#89-#92) with strict nested acoustics schema
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 899, "method": "tools/list", "params": {} }).to_string();
        let (st_tl, _, b_tl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st_tl, StatusCode::OK);
        let tl_j: serde_json::Value = serde_json::from_slice(&b_tl).unwrap();
        let tools_arr = tl_j["result"]["tools"].as_array().unwrap();
        for name in
            ["revcraft_analyze_point_cloud", "revcraft_analyze_room_acoustics", "revcraft_generate_rebar_bbs", "revcraft_export_saf_xlsx"]
        {
            let found = tools_arr.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing MCP tool {name}"));
            if name == "revcraft_analyze_room_acoustics" {
                let rooms_items = &found["inputSchema"]["properties"]["rooms"]["items"];
                assert_eq!(rooms_items["additionalProperties"], false);
                assert_eq!(rooms_items["properties"]["surfaces"]["items"]["additionalProperties"], false);
            }
        }

        // 5. MCP tools #89-#92 end-to-end via JSON-RPC tools/call (Viewer+)
        for (idx, (tool, args)) in [
            ("revcraft_analyze_point_cloud", serde_json::json!({ "ascii_xyz": xyz, "min_inliers": 20 })),
            ("revcraft_analyze_room_acoustics", serde_json::json!({ "use_type": "conference" })),
            ("revcraft_generate_rebar_bbs", serde_json::json!({ "rounding_mode": "nearest25", "include_csv": false })),
            ("revcraft_export_saf_xlsx", serde_json::json!({ "include_xlsx_base64": false, "include_surface_members": false })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 900 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK, "MCP {tool} HTTP status {st}: {}", String::from_utf8_lossy(&body));
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} returned error: {j}");
        }

        // 6. Auth (401/403) + strict deny_unknown_fields (422) + MCP UNKNOWN_FIELD
        for route in [
            "/api/studio/pointcloud/analyze",
            "/api/studio/acoustics/rt60",
            "/api/studio/structural/bbs",
            "/api/studio/structural/saf-export",
        ] {
            let (st401, _, _) = http_call(s.addr, Method::POST, route, None, Some("{}")).await;
            assert_eq!(st401, StatusCode::UNAUTHORIZED, "{route} must require auth");
            let (st403_out, _, _) = http_call(s.addr, Method::POST, route, Some(&s.outsider_tok), Some("{}")).await;
            assert_eq!(st403_out, StatusCode::FORBIDDEN, "{route} must reject outsider");
            let (st403_sc, _, _) = http_call(s.addr, Method::POST, route, Some(&s.wrong_scope_tok), Some("{}")).await;
            assert_eq!(st403_sc, StatusCode::FORBIDDEN, "{route} must reject wrong scope");
            let (st422, _, _) = http_call(s.addr, Method::POST, route, Some(&s.viewer_tok), Some(r#"{"bogus_field":1}"#)).await;
            assert_eq!(st422, StatusCode::UNPROCESSABLE_ENTITY, "{route} must reject unknown fields");
        }
        for (idx, tool) in
            ["revcraft_analyze_point_cloud", "revcraft_analyze_room_acoustics", "revcraft_generate_rebar_bbs", "revcraft_export_saf_xlsx"]
                .into_iter()
                .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 950 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": { "bogus_field": true } }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true);
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");
        }
        // Negative MCP invalid-params tests across all 4 Phase 33 tools
        for (idx, (tool, bad_args)) in [
            ("revcraft_analyze_point_cloud", serde_json::json!({})),
            ("revcraft_analyze_room_acoustics", serde_json::json!({ "mode": "bogus" })),
            ("revcraft_generate_rebar_bbs", serde_json::json!({ "rounding_mode": "bogus" })),
            ("revcraft_export_saf_xlsx", serde_json::json!({ "saf_support_type": "Floating" })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 970 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": bad_args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} invalid params must return isError: true");
        }

        // 7. Negative validation tests across all 4 endpoints
        for payload in [
            r#"{}"#,
            r#"{"ascii_xyz":"0 0 0\n","las_base64":"TEFTRg=="}"#,
            r#"{"ascii_xyz":"0 0 0\n","format":"las_base64"}"#,
            r#"{"las_base64":"!!!not-base64!!!"}"#,
            r#"{"las_base64":"Tk9UX0xBU19NQUdJQw=="}"#,
            r#"{"las_base64":"QUFB="}"#,
            r#"{"ascii_xyz":"0 0 0\n","voxel_size_m":0.0}"#,
            r#"{"ascii_xyz":"0 0 0\n","max_planes":0}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/pointcloud/analyze", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "pointcloud payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
        }
        for payload in [
            r#"{"mode":"bogus"}"#,
            r#"{"mode":"custom"}"#,
            r#"{"mode":"model","rooms":[{"name":"R","volume_m3":100,"surfaces":[{"name":"S","area_m2":50,"material":"gypsum"}]}]}"#,
            r#"{"use_type":"spaceship"}"#,
            r#"{"background_noise_dba":5.0}"#,
            r#"{"rooms":[{"name":"","volume_m3":100,"surfaces":[{"name":"S","area_m2":50,"material":"gypsum"}]}]}"#,
            r#"{"rooms":[{"name":"R","volume_m3":100,"surfaces":[{"name":"S","area_m2":50,"material":"gypsum","alpha_bands":[0.1,0.1,0.1,0.1,0.1,0.1]}]}]}"#,
            r#"{"rooms":[{"name":"R","volume_m3":100,"surfaces":[{"name":"S","area_m2":50,"alpha_bands":[0.1,0.1,1.2,0.1,0.1,0.1]}]}]}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/acoustics/rt60", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "acoustics payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
        }
        // Nested unknown field in acoustics -> 422
        let (st_ac_422, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/acoustics/rt60",
            Some(&s.viewer_tok),
            Some(r#"{"rooms":[{"name":"R","volume_m3":100,"surfaces":[{"name":"S","area_m2":50,"material":"gypsum","extra":1}]}]}"#),
        )
        .await;
        assert_eq!(st_ac_422, StatusCode::UNPROCESSABLE_ENTITY);

        for (payload, expected) in [
            (r#"{"rounding_mode":"bogus"}"#, StatusCode::BAD_REQUEST),
            (r#"{"element_ids":[]}"#, StatusCode::BAD_REQUEST),
            (r#"{"element_ids":[999999]}"#, StatusCode::NOT_FOUND),
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/structural/bbs", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, expected, "BBS payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
        }
        for (payload, expected) in [
            (r#"{"saf_snap_tol_m":0.0}"#, StatusCode::BAD_REQUEST),
            (r#"{"saf_support_type":"Floating"}"#, StatusCode::BAD_REQUEST),
            (r#"{"element_ids":[]}"#, StatusCode::BAD_REQUEST),
            (r#"{"element_ids":[999999]}"#, StatusCode::NOT_FOUND),
        ] {
            let (st, _, body) =
                http_call(s.addr, Method::POST, "/api/studio/structural/saf-export", Some(&s.viewer_tok), Some(payload)).await;
            assert_eq!(st, expected, "SAF payload {payload} got {st}: {}", String::from_utf8_lossy(&body));
        }
    }

    #[tokio::test]
    async fn phase34_thermal_hlr_alignment_solids_e2e() {
        let s = spawn_test_studio().await;

        // 1. ISO 6946 Compound Assembly Thermal U-Value & NYCECC 2020 Compliance
        let th_body = serde_json::json!({
            "assembly_name": "NYCECC Wall | Type A\nExterior",
            "element_type": "wall",
            "heat_flow": "horizontal",
            "layers": [
                { "name": "Brick Veneer", "thickness_m": 0.100, "conductivity_w_mk": 0.77 },
                { "name": "Mineral Wool CI", "thickness_m": 0.120, "conductivity_w_mk": 0.036 },
                { "name": "CMU Backup", "thickness_m": 0.200, "conductivity_w_mk": 1.11 },
                { "name": "Gypsum Board", "thickness_m": 0.016, "conductivity_w_mk": 0.16 }
            ],
            "include_markdown": true
        })
        .to_string();
        let (st_th, _, b_th) = http_call(s.addr, Method::POST, "/api/studio/thermal/iso6946", Some(&s.viewer_tok), Some(&th_body)).await;
        assert_eq!(st_th, StatusCode::OK, "ISO 6946 failed: {}", String::from_utf8_lossy(&b_th));
        let th_j: serde_json::Value = serde_json::from_slice(&b_th).unwrap();
        let u_val = th_j["report"]["u_value_w_m2k"].as_f64().unwrap();
        let r_tot = th_j["report"]["r_total_m2kw"].as_f64().unwrap();
        // Analytical ISO 6946 check: R_si(0.13) + 0.10/0.77 + 0.12/0.036 + 0.20/1.11 + 0.016/0.16 + R_se(0.04)
        let expected_r = 0.13 + (0.10 / 0.77) + (0.12 / 0.036) + (0.20 / 1.11) + (0.016 / 0.16) + 0.04;
        assert!((r_tot - expected_r).abs() < 1e-4, "expected R={expected_r}, got {r_tot}");
        assert!((u_val - 1.0 / expected_r).abs() < 1e-4);
        assert_eq!(th_j["nycecc_compliant"], true);
        assert!(th_j["markdown"].as_str().unwrap().contains(r"NYCECC Wall \| Type A Exterior"));

        // Non-compliant bare concrete wall fails NYCECC 2020
        let th_fail = serde_json::json!({
            "assembly_name": "Bare Concrete Wall",
            "element_type": "wall",
            "heat_flow": "horizontal",
            "layers": [{ "name": "Concrete", "thickness_m": 0.200, "conductivity_w_mk": 1.65 }]
        })
        .to_string();
        let (st_thf, _, b_thf) = http_call(s.addr, Method::POST, "/api/studio/thermal/iso6946", Some(&s.viewer_tok), Some(&th_fail)).await;
        assert_eq!(st_thf, StatusCode::OK);
        let thf_j: serde_json::Value = serde_json::from_slice(&b_thf).unwrap();
        assert_eq!(thf_j["nycecc_compliant"], false);

        // ISO 6946 upward vs downward heat flow distinct R_si (0.17 - 0.10 = 0.07)
        let th_up = serde_json::json!({
            "assembly_name": "Roof Slab",
            "element_type": "roof",
            "heat_flow": "upward",
            "layers": [{ "name": "Polyiso", "thickness_m": 0.15, "conductivity_w_mk": 0.024 }]
        })
        .to_string();
        let th_dn = serde_json::json!({
            "assembly_name": "Floor Slab",
            "element_type": "floor",
            "heat_flow": "downward",
            "layers": [{ "name": "Polyiso", "thickness_m": 0.15, "conductivity_w_mk": 0.024 }]
        })
        .to_string();
        let (st_up, _, b_up) = http_call(s.addr, Method::POST, "/api/studio/thermal/iso6946", Some(&s.viewer_tok), Some(&th_up)).await;
        let (st_dn, _, b_dn) = http_call(s.addr, Method::POST, "/api/studio/thermal/iso6946", Some(&s.viewer_tok), Some(&th_dn)).await;
        assert_eq!(st_up, StatusCode::OK);
        assert_eq!(st_dn, StatusCode::OK);
        let r_up = serde_json::from_slice::<serde_json::Value>(&b_up).unwrap()["report"]["r_total_m2kw"].as_f64().unwrap();
        let r_dn = serde_json::from_slice::<serde_json::Value>(&b_dn).unwrap()["report"]["r_total_m2kw"].as_f64().unwrap();
        assert!(((r_dn - r_up) - 0.07).abs() < 1e-4, "expected R_si delta 0.07, got {}", r_dn - r_up);

        // ISO 6946 negative validation: XOR conductivity/r_value + invalid element_type + nested unknown field
        for bad_th in [
            r#"{"assembly_name":"X","element_type":"wall","heat_flow":"horizontal","layers":[{"name":"L","thickness_m":0.1,"conductivity_w_mk":0.5,"r_value_m2kw":0.2}]}"#,
            r#"{"assembly_name":"X","element_type":"wall","heat_flow":"horizontal","layers":[{"name":"L","thickness_m":0.1}]}"#,
            r#"{"assembly_name":"X","element_type":"spaceship","heat_flow":"horizontal","layers":[{"name":"L","thickness_m":0.1,"conductivity_w_mk":0.5}]}"#,
        ] {
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/thermal/iso6946", Some(&s.viewer_tok), Some(bad_th)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "ISO 6946 bad payload {bad_th} got {st}: {}", String::from_utf8_lossy(&body));
        }
        let (st_th_422, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/thermal/iso6946",
            Some(&s.viewer_tok),
            Some(r#"{"assembly_name":"X","element_type":"wall","layers":[{"name":"L","thickness_m":0.1,"conductivity_w_mk":0.5,"extra":1}]}"#),
        )
        .await;
        assert_eq!(st_th_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 2. ISO 128 Vector HLR 2D Section / Elevation SVG & PDF 1.7 Sheet Generator
        let hlr_body = serde_json::json!({
            "preset": "section-aa",
            "sheet_size": "arch-d",
            "show_hidden": true,
            "include_svg": true,
            "include_pdf_base64": true
        })
        .to_string();
        let (st_hlr, _, b_hlr) =
            http_call(s.addr, Method::POST, "/api/studio/views/hlr-section", Some(&s.viewer_tok), Some(&hlr_body)).await;
        assert_eq!(st_hlr, StatusCode::OK, "HLR section failed: {}", String::from_utf8_lossy(&b_hlr));
        let hlr_j: serde_json::Value = serde_json::from_slice(&b_hlr).unwrap();
        assert_eq!(hlr_j["preset"], "SECTION A-A");
        assert!(hlr_j["svg"].as_str().unwrap().contains("<svg"));
        let pdf_b64 = hlr_j["pdf_base64"].as_str().unwrap();
        assert!(
            pdf_b64.starts_with("JVBERi0xLjc"),
            "Vector PDF must start with %PDF-1.7 (JVBERi0xLjc), got {}",
            &pdf_b64[..pdf_b64.len().min(12)]
        );
        assert!(hlr_j["pdf_byte_len"].as_u64().unwrap() > 400);

        // HLR gated output (include_svg=false, include_pdf_base64=false) + show_hidden=false + invalid preset/sheet_size
        let hlr_gated = serde_json::json!({
            "preset": "section-aa",
            "sheet_size": "arch-d",
            "show_hidden": false,
            "include_svg": false,
            "include_pdf_base64": false
        })
        .to_string();
        let (st_hg, _, b_hg) =
            http_call(s.addr, Method::POST, "/api/studio/views/hlr-section", Some(&s.viewer_tok), Some(&hlr_gated)).await;
        assert_eq!(st_hg, StatusCode::OK);
        let hg_j: serde_json::Value = serde_json::from_slice(&b_hg).unwrap();
        assert_eq!(hg_j["svg_byte_len"].as_u64().unwrap(), 0);
        assert_eq!(hg_j["pdf_byte_len"].as_u64().unwrap(), 0);
        assert!(hg_j["svg"].is_null());
        assert!(hg_j["pdf_base64"].is_null());
        assert_eq!(hg_j["show_hidden"], false);
        let hlr_no_hidden = serde_json::json!({
            "preset": "section-aa",
            "sheet_size": "arch-d",
            "show_hidden": false,
            "include_svg": true,
            "include_pdf_base64": false
        })
        .to_string();
        let (st_hnh, _, b_hnh) =
            http_call(s.addr, Method::POST, "/api/studio/views/hlr-section", Some(&s.viewer_tok), Some(&hlr_no_hidden)).await;
        assert_eq!(st_hnh, StatusCode::OK);
        let hnh_j: serde_json::Value = serde_json::from_slice(&b_hnh).unwrap();
        assert_eq!(hnh_j["show_hidden"], false);
        assert!(hnh_j["svg_byte_len"].as_u64().unwrap() <= hlr_j["svg_byte_len"].as_u64().unwrap());
        for bad_hlr in [r#"{"preset":"isometric-mars"}"#, r#"{"sheet_size":"billboard-99"}"#] {
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/views/hlr-section", Some(&s.viewer_tok), Some(bad_hlr)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "HLR bad payload {bad_hlr} should 400");
        }

        // 3. IFC4X3 (ISO 16739-1:2024) Infrastructure Alignment with Fresnel Clothoid & Linear Placement
        let align_body = serde_json::json!({
            "name": "I-95 Viaduct Centerline",
            "crs_epsg": "EPSG:32618",
            "eastings": 583960.0,
            "northings": 4507523.0,
            "orthogonal_height": 12.5,
            "start_station_m": 0.0,
            "sample_interval_m": 20.0,
            "horizontal_segments": [
                { "kind": "line", "length_m": 100.0 },
                { "kind": "clothoid", "length_m": 60.0, "start_radius_m": 0.0, "end_radius_m": 300.0 },
                { "kind": "circular_arc", "length_m": 80.0, "start_radius_m": 300.0 }
            ],
            "vertical_segments": [
                { "kind": "constant_gradient", "horizontal_length_m": 120.0, "start_height_m": 10.0, "start_gradient": 0.02 },
                { "kind": "parabolic_arc", "horizontal_length_m": 120.0, "start_height_m": 12.4, "start_gradient": 0.02, "end_gradient": -0.01 }
            ],
            "linear_placements": [
                { "name": "Pier-01 */ #999=IFCWALL(); /*", "station_m": 160.0, "offset_lateral_m": 0.0, "offset_vertical_m": -1.5 }
            ],
            "include_ifc43_step": true,
            "include_markdown": true
        })
        .to_string();
        let (st_al, _, b_al) =
            http_call(s.addr, Method::POST, "/api/studio/infra/ifc43-alignment", Some(&s.viewer_tok), Some(&align_body)).await;
        assert_eq!(st_al, StatusCode::OK, "IFC4X3 alignment failed: {}", String::from_utf8_lossy(&b_al));
        let al_j: serde_json::Value = serde_json::from_slice(&b_al).unwrap();
        assert!((al_j["total_length_m"].as_f64().unwrap() - 240.0).abs() < 1e-6);
        assert_eq!(al_j["linear_placements"].as_array().unwrap().len(), 1);
        // Analytical Fresnel clothoid check at station 160.0 (end of 100m line + 60m clothoid to R=300m, theta=0.1 rad):
        let lp0 = &al_j["linear_placements"][0];
        let theta = 0.1_f64;
        let expected_dx = 60.0 * (1.0 - theta.powi(2) / 10.0 + theta.powi(4) / 216.0);
        let expected_dy = 60.0 * (theta / 3.0 - theta.powi(3) / 42.0);
        let expected_e = 583960.0 + 100.0 + expected_dx;
        let expected_n = 4507523.0 + expected_dy;
        assert!((lp0["easting_m"].as_f64().unwrap() - expected_e).abs() < 1e-3, "clothoid E mismatch: {lp0}");
        assert!((lp0["northing_m"].as_f64().unwrap() - expected_n).abs() < 1e-3, "clothoid N mismatch: {lp0}");
        let st160 = al_j["stations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|st| (st["station_m"].as_f64().unwrap() - 160.0).abs() < 1e-6)
            .expect("station 160.0 present");
        assert!((st160["azimuth_rad"].as_f64().unwrap() - theta).abs() < 1e-5, "clothoid azimuth mismatch: {st160}");
        let step = al_j["ifc43_step"].as_str().unwrap();
        assert!(step.contains("IFC4X3_ADD2"));
        assert!(step.contains("IFCPROJECTEDCRS('EPSG:32618','EPSG:32618',$,$,$,$,$);"));
        assert!(step.contains("IFCMAPCONVERSION"));
        assert!(step.contains("IFCALIGNMENT"));
        assert!(step.contains("IFCRELNESTS"));
        assert!(step.contains("IFCLINE(#10,#12)"));
        assert!(step.contains("IFCCLOTHOID(#13,"));
        assert!(step.contains(".DISCONTINUOUS."));
        assert!(step.contains("IFCLINEARPLACEMENT"));
        // STEP comment injection neutralized
        assert!(!step.contains("#999=IFCWALL"));
        assert!(!step.contains("/* Pier-01"));
        assert!(al_j["markdown"].as_str().unwrap().contains("I-95 Viaduct Centerline"));

        // IFC4X3 negative validation: small arc radius, degenerate clothoid, out-of-range linear placement, nested unknown field
        for bad_al in [
            r#"{"name":"A","horizontal_segments":[{"kind":"circular_arc","length_m":10.0,"start_radius_m":0.2}]}"#,
            r#"{"name":"A","horizontal_segments":[{"kind":"clothoid","length_m":50.0,"start_radius_m":300.0,"end_radius_m":300.0}]}"#,
            r#"{"name":"A","horizontal_segments":[{"kind":"line","length_m":50.0}],"linear_placements":[{"name":"P","station_m":-1.0}]}"#,
            r#"{"name":"A","horizontal_segments":[{"kind":"line","length_m":50.0}],"linear_placements":[{"name":"P","station_m":999.0}]}"#,
        ] {
            let (st, _, body) =
                http_call(s.addr, Method::POST, "/api/studio/infra/ifc43-alignment", Some(&s.viewer_tok), Some(bad_al)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "IFC4X3 bad payload {bad_al} got {st}: {}", String::from_utf8_lossy(&body));
        }
        let (st_al_422, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/infra/ifc43-alignment",
            Some(&s.viewer_tok),
            Some(r#"{"name":"A","horizontal_segments":[{"kind":"line","length_m":50.0,"extra":1}]}"#),
        )
        .await;
        assert_eq!(st_al_422, StatusCode::UNPROCESSABLE_ENTITY);

        // 4. Parametric Solid Geometry Engine (W-Shape, Sloped Glazing, Multi-Story IBC Stair)
        let wshape_body = serde_json::json!({
            "kind": "w_shape",
            "preset": "W14X90",
            "length_m": 6.0
        })
        .to_string();
        let (st_ws, _, b_ws) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&wshape_body)).await;
        assert_eq!(st_ws, StatusCode::OK, "W-shape failed: {}", String::from_utf8_lossy(&b_ws));
        let ws_j: serde_json::Value = serde_json::from_slice(&b_ws).unwrap();
        assert_eq!(ws_j["watertight"], true);
        let mass = ws_j["section_properties"]["mass_kg_per_m"].as_f64().unwrap();
        assert!((mass - 133.9).abs() < 6.0, "W14X90 mass expected ~133.9 kg/m, got {mass}");

        // Custom W-shape happy path + invalid 2*tf >= d rejection
        let ws_custom = serde_json::json!({
            "kind": "w_shape",
            "depth_d_m": 0.400,
            "flange_width_bf_m": 0.200,
            "web_thickness_tw_m": 0.012,
            "flange_thickness_tf_m": 0.020,
            "length_m": 5.0
        })
        .to_string();
        let (st_wsc, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&ws_custom)).await;
        assert_eq!(st_wsc, StatusCode::OK);
        let ws_bad = serde_json::json!({
            "kind": "w_shape",
            "depth_d_m": 0.040,
            "flange_width_bf_m": 0.200,
            "web_thickness_tw_m": 0.012,
            "flange_thickness_tf_m": 0.025,
            "length_m": 5.0
        })
        .to_string();
        let (st_wsb, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&ws_bad)).await;
        assert_eq!(st_wsb, StatusCode::BAD_REQUEST);

        let cg_body = serde_json::json!({
            "kind": "sloped_glazing",
            "span_u_m": 6.0,
            "slant_v_m": 3.6,
            "slope_deg": 25.0,
            "max_spacing_u_m": 1.5,
            "max_spacing_v_m": 1.2
        })
        .to_string();
        let (st_cg, _, b_cg) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&cg_body)).await;
        assert_eq!(st_cg, StatusCode::OK, "Sloped glazing failed: {}", String::from_utf8_lossy(&b_cg));
        let cg_j: serde_json::Value = serde_json::from_slice(&b_cg).unwrap();
        assert_eq!(cg_j["watertight"], true);
        assert!(cg_j["panel_count"].as_u64().unwrap() >= 12);

        // Sloped glazing flat (0 deg) vs sloped (25 deg) + MAX_CURTAIN_PANELS DoS cap -> 400
        let cg_flat = serde_json::json!({
            "kind": "sloped_glazing",
            "span_u_m": 6.0,
            "slant_v_m": 3.6,
            "slope_deg": 0.0,
            "max_spacing_u_m": 1.5,
            "max_spacing_v_m": 1.2
        })
        .to_string();
        let (st_cgf, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&cg_flat)).await;
        assert_eq!(st_cgf, StatusCode::OK);
        let cg_dos = serde_json::json!({
            "kind": "sloped_glazing",
            "span_u_m": 100.0,
            "slant_v_m": 100.0,
            "slope_deg": 15.0,
            "max_spacing_u_m": 1.0,
            "max_spacing_v_m": 1.0
        })
        .to_string();
        let (st_cgd, _, _) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&cg_dos)).await;
        assert_eq!(st_cgd, StatusCode::BAD_REQUEST);

        let stair_body = serde_json::json!({
            "kind": "multi_story_stair",
            "topology": "u_shape",
            "width_m": 1.2,
            "story_heights_m": [3.2, 3.2],
            "max_riser_m": 0.178,
            "tread_depth_m": 0.28,
            "include_railings": true
        })
        .to_string();
        let (st_st, _, b_st) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&stair_body)).await;
        assert_eq!(st_st, StatusCode::OK, "Multi-story stair failed: {}", String::from_utf8_lossy(&b_st));
        let st_j: serde_json::Value = serde_json::from_slice(&b_st).unwrap();
        assert_eq!(st_j["watertight"], true);
        assert_eq!(st_j["ibc_compliant"], true);

        // Non-compliant narrow stair (width_m=0.9 < 1.118m IBC) -> ibc_compliant=false + MAX_TOTAL_STAIR_RISERS DoS cap -> 400
        let stair_nc = serde_json::json!({
            "kind": "multi_story_stair",
            "topology": "straight",
            "width_m": 0.9,
            "story_heights_m": [3.2],
            "max_riser_m": 0.178,
            "tread_depth_m": 0.28
        })
        .to_string();
        let (st_snc, _, b_snc) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&stair_nc)).await;
        assert_eq!(st_snc, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_snc).unwrap()["ibc_compliant"], false);
        let stair_dos = serde_json::json!({
            "kind": "multi_story_stair",
            "topology": "u_shape",
            "width_m": 1.2,
            "story_heights_m": [11.0, 11.0, 11.0, 11.0, 11.0, 11.0, 11.0, 11.0, 11.0, 11.0],
            "max_riser_m": 0.105,
            "tread_depth_m": 0.28
        })
        .to_string();
        let (st_sdos, _, b_sdos) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/parametric-solids", Some(&s.viewer_tok), Some(&stair_dos)).await;
        assert_eq!(st_sdos, StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&b_sdos).contains("1000 total risers"));

        // 5. MCP tools #93-#96 end-to-end (tools/list + tools/call + UNKNOWN_FIELD + invalid params)
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 990, "method": "tools/list", "params": {} }).to_string();
        let (st_tl, _, b_tl) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st_tl, StatusCode::OK);
        let tl_j: serde_json::Value = serde_json::from_slice(&b_tl).unwrap();
        let tools_arr = tl_j["result"]["tools"].as_array().unwrap();
        for name in [
            "revcraft_analyze_iso6946_thermal",
            "revcraft_generate_hlr_section",
            "revcraft_generate_ifc43_alignment",
            "revcraft_analyze_parametric_solids",
        ] {
            assert!(tools_arr.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
        }

        for (idx, (tool, args)) in [
            (
                "revcraft_analyze_iso6946_thermal",
                serde_json::json!({
                    "assembly_name": "Roof R-38",
                    "element_type": "roof",
                    "heat_flow": "upward",
                    "layers": [{ "name": "Polyiso", "thickness_m": 0.15, "conductivity_w_mk": 0.024 }]
                }),
            ),
            ("revcraft_generate_hlr_section", serde_json::json!({ "preset": "north", "include_svg": false, "include_pdf_base64": false })),
            (
                "revcraft_generate_ifc43_alignment",
                serde_json::json!({ "name": "Track-1", "horizontal_segments": [{ "kind": "line", "length_m": 50.0 }] }),
            ),
            ("revcraft_analyze_parametric_solids", serde_json::json!({ "kind": "w_shape", "preset": "W18X50", "length_m": 4.0 })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1000 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
        }

        // 6. Auth (401/403) + deny_unknown_fields (422) + MCP UNKNOWN_FIELD + invalid params
        for route in [
            "/api/studio/thermal/iso6946",
            "/api/studio/views/hlr-section",
            "/api/studio/infra/ifc43-alignment",
            "/api/studio/geometry/parametric-solids",
        ] {
            let (st401, _, _) = http_call(s.addr, Method::POST, route, None, Some("{}")).await;
            assert_eq!(st401, StatusCode::UNAUTHORIZED);
            let (st403_out, _, _) = http_call(s.addr, Method::POST, route, Some(&s.outsider_tok), Some("{}")).await;
            assert_eq!(st403_out, StatusCode::FORBIDDEN);
            let (st403_sc, _, _) = http_call(s.addr, Method::POST, route, Some(&s.wrong_scope_tok), Some("{}")).await;
            assert_eq!(st403_sc, StatusCode::FORBIDDEN);
            let (st422, _, _) = http_call(s.addr, Method::POST, route, Some(&s.viewer_tok), Some(r#"{"bogus":1}"#)).await;
            assert_eq!(st422, StatusCode::UNPROCESSABLE_ENTITY);
        }
        for (idx, tool) in [
            "revcraft_analyze_iso6946_thermal",
            "revcraft_generate_hlr_section",
            "revcraft_generate_ifc43_alignment",
            "revcraft_analyze_parametric_solids",
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1050 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": { "bogus": true } }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true);
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");
        }

        // MCP INVALID_PARAM_VALUE negative tests across all 4 Phase 34 tools + nested UNKNOWN_FIELD
        for (idx, (tool, args, expected_code)) in [
            (
                "revcraft_analyze_iso6946_thermal",
                serde_json::json!({ "assembly_name": "Bad", "element_type": "wall", "layers": [] }),
                "INVALID_PARAM_VALUE",
            ),
            (
                "revcraft_analyze_iso6946_thermal",
                serde_json::json!({
                    "assembly_name": "BadNested",
                    "element_type": "wall",
                    "layers": [{ "name": "L", "thickness_m": 0.1, "conductivity_w_mk": 0.5, "extra": 1 }]
                }),
                "INVALID_PARAMS",
            ),
            ("revcraft_generate_hlr_section", serde_json::json!({ "preset": "bogus-view" }), "INVALID_PARAM_VALUE"),
            (
                "revcraft_generate_ifc43_alignment",
                serde_json::json!({ "name": "BadAlign", "horizontal_segments": [{ "kind": "clothoid", "length_m": 50.0, "start_radius_m": 300.0, "end_radius_m": 300.0 }] }),
                "INVALID_PARAM_VALUE",
            ),
            (
                "revcraft_generate_ifc43_alignment",
                serde_json::json!({ "name": "BadNested", "horizontal_segments": [{ "kind": "line", "length_m": 50.0, "extra": 1 }] }),
                "INVALID_PARAMS",
            ),
            (
                "revcraft_analyze_parametric_solids",
                serde_json::json!({ "kind": "w_shape", "preset": "W99X999", "length_m": 4.0 }),
                "INVALID_PARAM_VALUE",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1070 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase35_curved_wall_joins_sheet_svg_rvt_forensics_e2e() {
        let s = spawn_test_studio().await;

        // 1. POST /api/studio/geometry/curved-wall — semicircular arc (R=2.0m, L=2*pi) with door opening
        let arc_body = serde_json::json!({
            "kind": "arc",
            "start": [0.0, 0.0],
            "end": [4.0, 0.0],
            "mid": [2.0, 2.0],
            "thickness_m": 0.25,
            "base_z_m": 0.0,
            "height_m": 3.0,
            "max_chord_err_m": 0.002,
            "openings": [
                { "s_min_m": 2.0, "s_max_m": 3.0, "z_min_m": 0.0, "z_max_m": 2.1 }
            ],
            "include_footprint": true,
            "include_markdown": true
        })
        .to_string();
        let (st_arc, _, b_arc) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/curved-wall", Some(&s.viewer_tok), Some(&arc_body)).await;
        assert_eq!(st_arc, StatusCode::OK, "curved-wall arc failed: {}", String::from_utf8_lossy(&b_arc));
        let j_arc: serde_json::Value = serde_json::from_slice(&b_arc).unwrap();
        assert_eq!(j_arc["kind"], "arc");
        assert_eq!(j_arc["watertight"], true);
        let arc_len = j_arc["centerline_length_m"].as_f64().unwrap();
        assert!((arc_len - 2.0 * std::f64::consts::PI).abs() < 1e-4, "expected 2*pi, got {arc_len}");
        let radius = j_arc["resolved_arc"]["radius_m"].as_f64().unwrap();
        assert!((radius - 2.0).abs() < 1e-4, "expected radius 2.0, got {radius}");
        let bulge = j_arc["resolved_arc"]["bulge"].as_f64().unwrap();
        assert!((bulge.abs() - 1.0).abs() < 1e-4, "semicircle bulge must be +/-1.0, got {bulge}");
        let vol = j_arc["volume_m3"].as_f64().unwrap();
        let expected_vol = (2.0 * std::f64::consts::PI) * 0.25 * 3.0 - 1.0 * 0.25 * 2.1;
        assert!((vol - expected_vol).abs() < 0.08, "curved wall volume {vol} vs {expected_vol}");
        assert!(j_arc["footprint_polygon"].as_array().unwrap().len() >= 8);
        assert!(j_arc["markdown_report"].as_str().unwrap().contains("Curved Wall"));

        // 1b. Curved wall via DXF bulge + Cubic Bezier + gating (include_footprint=false)
        let bulge_body = serde_json::json!({
            "kind": "arc_bulge",
            "start": [0.0, 0.0],
            "end": [4.0, 0.0],
            "bulge": -1.0,
            "thickness_m": 0.20,
            "height_m": 3.0,
            "include_footprint": false
        })
        .to_string();
        let (st_b, _, b_b) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/curved-wall", Some(&s.viewer_tok), Some(&bulge_body)).await;
        assert_eq!(st_b, StatusCode::OK, "arc_bulge failed: {}", String::from_utf8_lossy(&b_b));
        let j_b: serde_json::Value = serde_json::from_slice(&b_b).unwrap();
        assert_eq!(j_b["watertight"], true);
        assert!((j_b["resolved_arc"]["radius_m"].as_f64().unwrap() - 2.0).abs() < 1e-4);
        assert!(j_b["footprint_polygon"].is_null(), "footprint_polygon should be omitted when include_footprint=false");

        let bez_body = serde_json::json!({
            "kind": "cubic_bezier",
            "start": [0.0, 0.0],
            "end": [6.0, 0.0],
            "c1": [2.0, 2.5],
            "c2": [4.0, -2.5],
            "thickness_m": 0.20,
            "height_m": 3.0
        })
        .to_string();
        let (st_bz, _, b_bz) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/curved-wall", Some(&s.viewer_tok), Some(&bez_body)).await;
        assert_eq!(st_bz, StatusCode::OK, "cubic_bezier failed: {}", String::from_utf8_lossy(&b_bz));
        let j_bz: serde_json::Value = serde_json::from_slice(&b_bz).unwrap();
        assert_eq!(j_bz["watertight"], true);
        let bz_len = j_bz["centerline_length_m"].as_f64().unwrap();
        assert!(bz_len > 6.5 && bz_len < 9.0, "unexpected bezier len {bz_len}");

        // 1c. Negative curved-wall cases (collinear arc, zero-length wall, bad opening range)
        for bad_cw in [
            r#"{"kind":"arc","start":[0,0],"end":[4,0],"mid":[2,0],"thickness_m":0.2,"height_m":3.0}"#,
            r#"{"kind":"line","start":[1,1],"end":[1,1],"thickness_m":0.2,"height_m":3.0}"#,
            r#"{"kind":"line","start":[0,0],"end":[4,0],"thickness_m":0.2,"height_m":3.0,"openings":[{"s_min_m":3.0,"s_max_m":2.0,"z_min_m":0.0,"z_max_m":2.0}]}"#,
        ] {
            let (st_err, _, _) =
                http_call(s.addr, Method::POST, "/api/studio/geometry/curved-wall", Some(&s.viewer_tok), Some(bad_cw)).await;
            assert_eq!(st_err, StatusCode::BAD_REQUEST, "expected 400 for {bad_cw}");
        }

        // 2. POST /api/studio/geometry/wall-joins — custom L-join + T-join + live model mode
        let wj_body = serde_json::json!({
            "mode": "custom",
            "walls": [
                { "id": 1, "start": [0.0, 0.0], "end": [6.0, 0.0], "thickness_m": 0.25, "priority": 2 },
                { "id": 2, "start": [6.0, 0.0], "end": [6.0, 5.0], "thickness_m": 0.25, "priority": 2 },
                { "id": 3, "start": [3.0, 0.0], "end": [3.0, 4.0], "thickness_m": 0.15, "priority": 1 }
            ],
            "include_polygons": true,
            "include_markdown": true
        })
        .to_string();
        let (st_wj, _, b_wj) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/wall-joins", Some(&s.viewer_tok), Some(&wj_body)).await;
        assert_eq!(st_wj, StatusCode::OK, "wall-joins custom failed: {}", String::from_utf8_lossy(&b_wj));
        let j_wj: serde_json::Value = serde_json::from_slice(&b_wj).unwrap();
        assert_eq!(j_wj["mode"], "custom");
        assert_eq!(j_wj["wall_count"], 3);
        assert!(j_wj["summary"]["miter_l_count"].as_u64().unwrap() >= 2, "expected L-join miter: {j_wj}");
        assert!(j_wj["summary"]["trim_t_count"].as_u64().unwrap() >= 1, "expected T-join trim: {j_wj}");
        assert_eq!(j_wj["polygons"].as_array().unwrap().len(), 3);
        assert!(j_wj["markdown_report"].as_str().unwrap().contains("Wall Join"));

        // 2b. Live Studio model mode + include_polygons=false
        let wj_model = serde_json::json!({ "mode": "model", "include_polygons": false }).to_string();
        let (st_wjm, _, b_wjm) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/wall-joins", Some(&s.viewer_tok), Some(&wj_model)).await;
        assert_eq!(st_wjm, StatusCode::OK, "wall-joins model failed: {}", String::from_utf8_lossy(&b_wjm));
        let j_wjm: serde_json::Value = serde_json::from_slice(&b_wjm).unwrap();
        assert_eq!(j_wjm["mode"], "model");
        assert!(j_wjm["wall_count"].as_u64().unwrap() >= 1);
        assert!(j_wjm["polygons"].is_null());

        // 2c. Negative wall-joins (empty custom walls)
        let (st_wje, _, _) = http_call(
            s.addr,
            Method::POST,
            "/api/studio/geometry/wall-joins",
            Some(&s.viewer_tok),
            Some(r#"{"mode":"custom","walls":[]}"#),
        )
        .await;
        assert_eq!(st_wje, StatusCode::BAD_REQUEST);

        // 3. POST /api/studio/views/sheet-svg — live architectural floor plan SVG 1.1 + gating
        let svg_body = serde_json::json!({ "include_svg": true }).to_string();
        let (st_svg, _, b_svg) = http_call(s.addr, Method::POST, "/api/studio/views/sheet-svg", Some(&s.viewer_tok), Some(&svg_body)).await;
        assert_eq!(st_svg, StatusCode::OK, "sheet-svg failed: {}", String::from_utf8_lossy(&b_svg));
        let j_svg: serde_json::Value = serde_json::from_slice(&b_svg).unwrap();
        let svg_str = j_svg["svg"].as_str().unwrap();
        assert!(svg_str.contains("<svg"), "expected valid SVG 1.1 root");
        assert!(svg_str.contains("wallHatch"), "expected architectural wall hatch pattern");
        assert!(j_svg["svg_bytes"].as_u64().unwrap() > 200);
        assert!(j_svg["wall_count"].as_u64().unwrap() >= 1);

        let svg_gated = serde_json::json!({ "include_svg": false }).to_string();
        let (st_sg, _, b_sg) = http_call(s.addr, Method::POST, "/api/studio/views/sheet-svg", Some(&s.viewer_tok), Some(&svg_gated)).await;
        assert_eq!(st_sg, StatusCode::OK);
        let j_sg: serde_json::Value = serde_json::from_slice(&b_sg).unwrap();
        assert!(j_sg["svg"].is_null(), "svg must be omitted when include_svg=false");
        assert_eq!(j_sg["svg_bytes"], 0);

        // 4. POST /api/studio/audit/rvt-forensics — live Studio .rvt binary forensics (clean-room OLE2 CFB)
        let rvt_body = serde_json::json!({ "source": "model", "include_markdown": true }).to_string();
        let (st_rvt, _, b_rvt) =
            http_call(s.addr, Method::POST, "/api/studio/audit/rvt-forensics", Some(&s.viewer_tok), Some(&rvt_body)).await;
        assert_eq!(st_rvt, StatusCode::OK, "rvt-forensics model failed: {}", String::from_utf8_lossy(&b_rvt));
        let j_rvt: serde_json::Value = serde_json::from_slice(&b_rvt).unwrap();
        assert_eq!(j_rvt["source"], "model");
        assert_eq!(j_rvt["ole2_signature_valid"], true);
        assert!(j_rvt["file_bytes"].as_u64().unwrap() >= 512);
        assert!(j_rvt["stream_count"].as_u64().unwrap() >= 1);
        assert!(j_rvt["basic_file_info"]["release"].as_u64().unwrap() >= 2015);
        let grades = j_rvt["stream_coverage"].as_array().unwrap();
        assert!(!grades.is_empty());
        for g in grades {
            let grade = g["grade"].as_str().unwrap();
            assert!(
                matches!(grade, "Full" | "Partial" | "Detected" | "None"),
                "semantic grade must be Full/Partial/Detected/None, got {grade}"
            );
        }
        assert!(j_rvt["markdown_report"].as_str().unwrap().contains("RVT Binary Forensics"));

        // 4b. Negative rvt-forensics: invalid OLE2 magic & invalid Base64
        let bad_magic = serde_json::json!({ "source": "rvt_base64", "rvt_base64": "SGVsbG8gd29ybGQ=" }).to_string();
        let (st_bm, _, _) = http_call(s.addr, Method::POST, "/api/studio/audit/rvt-forensics", Some(&s.viewer_tok), Some(&bad_magic)).await;
        assert_eq!(st_bm, StatusCode::BAD_REQUEST, "non-OLE2 bytes must return 400");

        let bad_b64 = serde_json::json!({ "source": "rvt_base64", "rvt_base64": "!!!not-base64!!!" }).to_string();
        let (st_b64, _, _) = http_call(s.addr, Method::POST, "/api/studio/audit/rvt-forensics", Some(&s.viewer_tok), Some(&bad_b64)).await;
        assert_eq!(st_b64, StatusCode::BAD_REQUEST, "invalid base64 must return 400");

        // 5. MCP tools #97-#100 (100 MCP tools milestone!) + auth 401/403 + 422 + negative MCP tests
        let list_req = serde_json::json!({ "jsonrpc": "2.0", "id": 1100, "method": "tools/list", "params": {} }).to_string();
        let (st_list, _, b_list) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_req)).await;
        assert_eq!(st_list, StatusCode::OK);
        let j_list: serde_json::Value = serde_json::from_slice(&b_list).unwrap();
        let tools_arr = j_list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools_arr.len(), 128, "expected 128 MCP tools after Phase 42");
        for expected in
            ["revcraft_analyze_curved_wall", "revcraft_solve_wall_joins", "revcraft_generate_sheet_svg", "revcraft_inspect_rvt_forensics"]
        {
            assert!(tools_arr.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
        }

        // MCP tools/call happy path for #97-#100
        for (idx, (tool, args)) in [
            (
                "revcraft_analyze_curved_wall",
                serde_json::json!({ "kind": "arc", "start": [0.0, 0.0], "end": [4.0, 0.0], "mid": [2.0, 2.0], "thickness_m": 0.25, "height_m": 3.0 }),
            ),
            ("revcraft_solve_wall_joins", serde_json::json!({ "mode": "model" })),
            ("revcraft_generate_sheet_svg", serde_json::json!({ "include_svg": true })),
            ("revcraft_inspect_rvt_forensics", serde_json::json!({ "source": "model" })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1110 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
        }

        // Auth 401/403 + 422 deny_unknown_fields on all 4 Phase 35 HTTP routes
        for route in [
            "/api/studio/geometry/curved-wall",
            "/api/studio/geometry/wall-joins",
            "/api/studio/views/sheet-svg",
            "/api/studio/audit/rvt-forensics",
        ] {
            let (st401, _, _) = http_call(s.addr, Method::POST, route, None, Some("{}")).await;
            assert_eq!(st401, StatusCode::UNAUTHORIZED);
            let (st403_out, _, _) = http_call(s.addr, Method::POST, route, Some(&s.outsider_tok), Some("{}")).await;
            assert_eq!(st403_out, StatusCode::FORBIDDEN);
            let (st403_sc, _, _) = http_call(s.addr, Method::POST, route, Some(&s.wrong_scope_tok), Some("{}")).await;
            assert_eq!(st403_sc, StatusCode::FORBIDDEN);
            let (st422, _, _) = http_call(s.addr, Method::POST, route, Some(&s.viewer_tok), Some(r#"{"bogus":1}"#)).await;
            assert_eq!(st422, StatusCode::UNPROCESSABLE_ENTITY);
        }

        // MCP UNKNOWN_FIELD + INVALID_PARAM_VALUE + nested INVALID_PARAMS
        for (idx, (tool, args, expected_code)) in [
            ("revcraft_analyze_curved_wall", serde_json::json!({ "bogus": true }), "UNKNOWN_FIELD"),
            ("revcraft_solve_wall_joins", serde_json::json!({ "bogus": true }), "UNKNOWN_FIELD"),
            ("revcraft_generate_sheet_svg", serde_json::json!({ "bogus": true }), "UNKNOWN_FIELD"),
            ("revcraft_inspect_rvt_forensics", serde_json::json!({ "bogus": true }), "UNKNOWN_FIELD"),
            (
                "revcraft_analyze_curved_wall",
                serde_json::json!({ "kind": "arc", "start": [0.0, 0.0], "end": [4.0, 0.0], "mid": [2.0, 0.0], "thickness_m": 0.25, "height_m": 3.0 }),
                "INVALID_PARAM_VALUE",
            ),
            (
                "revcraft_analyze_curved_wall",
                serde_json::json!({
                    "kind": "line",
                    "start": [0.0, 0.0],
                    "end": [4.0, 0.0],
                    "thickness_m": 0.25,
                    "height_m": 3.0,
                    "openings": [{ "s_min_m": 1.0, "s_max_m": 2.0, "z_min_m": 0.0, "z_max_m": 2.0, "extra": 1 }]
                }),
                "INVALID_PARAMS",
            ),
            (
                "revcraft_solve_wall_joins",
                serde_json::json!({ "mode": "custom", "walls": [{ "id": 1, "start": [0.0, 0.0], "end": [2.0, 0.0], "thickness_m": 0.2, "extra": 1 }] }),
                "INVALID_PARAMS",
            ),
            (
                "revcraft_generate_sheet_svg",
                serde_json::json!({ "level_filter": "L".repeat(129) }),
                "INVALID_PARAM_VALUE",
            ),
            ("revcraft_inspect_rvt_forensics", serde_json::json!({ "source": "rvt_base64" }), "INVALID_PARAM_VALUE"),
            ("revcraft_inspect_rvt_forensics", serde_json::json!({ "source": "rvt_base64", "rvt_base64": "SGVsbG8=" }), "INVALID_PARAM_VALUE"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1150 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase36_rebar_cage_obb_clash_mep_sizer_csi_qto_e2e() {
        let s = spawn_test_studio().await;

        // 1. Auth-before-parse: unauthenticated POST returns 401 on all 4 Phase 36 routes even with empty JSON
        for route in [
            "/api/studio/structural/rebar-cage",
            "/api/studio/coordination/obb-clash",
            "/api/studio/mep/size-segment",
            "/api/studio/qto/csi-takeoff",
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, route, None, Some("{}")).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{route} must reject unauthenticated requests with 401");
        }

        // 2. #101 Rebar Cage Generator (HTTP + analytical invariants)
        let rebar_req = serde_json::json!({
            "p0": [0.0, 0.0, 0.0],
            "p1": [0.0, 0.0, 3.6],
            "width_b": 0.45,
            "height_h": 0.45,
            "clear_cover_c": 0.04,
            "long_bar_dia": 0.020,
            "stirrup_dia": 0.010,
            "nx": 3,
            "ny": 3,
            "stirrup_spacing": 0.20
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/structural/rebar-cage", Some(&s.viewer_tok), Some(&rebar_req)).await;
        assert_eq!(st, StatusCode::OK, "rebar-cage failed: {}", String::from_utf8_lossy(&body));
        let rebar_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(rebar_j["longitudinal_bar_count"], 8);
        assert!(rebar_j["stirrup_count"].as_u64().unwrap() >= 18);
        assert!(rebar_j["total_steel_mass_kg"].as_f64().unwrap() > 80.0);
        assert_eq!(rebar_j["mesh_watertight"], true);
        assert!(rebar_j["steel_ratio_pct"].as_f64().unwrap() > 0.5);

        // 3. #102 3D OBB SAT Clash Solver (hard clash + clearance clash + clear)
        let obb_req = serde_json::json!({
            "clearance_m": 0.25,
            "include_clear_pairs": true,
            "elements": [
                { "id": "BEAM-1", "kind": "segment", "p0": [0.0, 0.0, 3.0], "p1": [6.0, 0.0, 3.0], "width_m": 0.30, "height_m": 0.50 },
                { "id": "DUCT-1", "kind": "segment", "p0": [3.0, -2.0, 3.0], "p1": [3.0, 2.0, 3.0], "width_m": 0.40, "height_m": 0.30 },
                { "id": "PIPE-1", "kind": "aabb", "min": [1.0, 0.20, 2.9], "max": [2.0, 0.35, 3.1] },
                { "id": "COL-FAR", "kind": "aabb", "min": [20.0, 20.0, 0.0], "max": [20.5, 20.5, 4.0] }
            ]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/coordination/obb-clash", Some(&s.viewer_tok), Some(&obb_req)).await;
        assert_eq!(st, StatusCode::OK, "obb-clash failed: {}", String::from_utf8_lossy(&body));
        let obb_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(obb_j["element_count"], 4);
        assert_eq!(obb_j["pairs_checked"], 6);
        assert!(obb_j["hard_clash_count"].as_u64().unwrap() >= 1);
        assert!(obb_j["clearance_clash_count"].as_u64().unwrap() >= 1);

        // 4. #103 MEP Segment Sizer (rectangular air duct + round water pipe)
        let mep_req = serde_json::json!({
            "section_kind": "rectangular",
            "width_m": 0.60,
            "height_m": 0.40,
            "flow_m3_s": 1.2,
            "fluid": "air",
            "length_m": 25.0
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/size-segment", Some(&s.viewer_tok), Some(&mep_req)).await;
        assert_eq!(st, StatusCode::OK, "mep size-segment failed: {}", String::from_utf8_lossy(&body));
        let mep_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!((mep_j["velocity_m_s"].as_f64().unwrap() - 5.0).abs() < 1e-6);
        assert_eq!(mep_j["flow_regime"], "turbulent");
        assert_eq!(mep_j["velocity_ok"], true);
        assert!(mep_j["total_pressure_drop_pa"].as_f64().unwrap() > 0.0);

        // 5. #104 CSI MasterFormat QTO & Cost Index (default gated + include_csv/include_markdown)
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/qto/csi-takeoff", Some(&s.viewer_tok), Some("{}")).await;
        assert_eq!(st, StatusCode::OK, "qto default failed: {}", String::from_utf8_lossy(&body));
        let qto_min: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(qto_min["csv"].is_null());
        assert!(qto_min["markdown"].is_null());
        assert_eq!(qto_min["cci"], 1.0);

        let qto_full_req = serde_json::json!({ "cci": 1.25, "include_csv": true, "include_markdown": true }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/qto/csi-takeoff", Some(&s.viewer_tok), Some(&qto_full_req)).await;
        assert_eq!(st, StatusCode::OK, "qto full failed: {}", String::from_utf8_lossy(&body));
        let qto_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(qto_j["cci"], 1.25);
        assert!(qto_j["csv"].as_str().unwrap().contains("CSI,Division,Description"));
        assert!(qto_j["markdown"].as_str().unwrap().contains("CSI"));

        // 6. MCP tools/list reports 104 tools including all 4 Phase 36 tools
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1200, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128, "expected 128 MCP tools");
        for name in ["revcraft_generate_rebar_cage", "revcraft_check_obb_clash", "revcraft_size_mep_segment", "revcraft_compute_csi_qto"] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
        }

        // 7. MCP positive calls across all 4 Phase 36 tools
        for (idx, (tool, args)) in [
            (
                "revcraft_generate_rebar_cage",
                serde_json::json!({ "p0": [0.0, 0.0, 0.0], "p1": [0.0, 0.0, 3.0], "width_b": 0.4, "height_h": 0.4 }),
            ),
            (
                "revcraft_check_obb_clash",
                serde_json::json!({
                    "elements": [
                        { "id": "A", "kind": "aabb", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0] },
                        { "id": "B", "kind": "aabb", "min": [0.5, 0.5, 0.5], "max": [1.5, 1.5, 1.5] }
                    ]
                }),
            ),
            (
                "revcraft_size_mep_segment",
                serde_json::json!({ "section_kind": "round", "diameter_m": 0.10, "flow_m3_s": 0.015, "fluid": "water" }),
            ),
            ("revcraft_compute_csi_qto", serde_json::json!({ "cci": 1.1 })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1210 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_ne!(j["result"]["isError"], true, "MCP {tool} failed: {j}");
        }

        // 8. Negative & boundary tests (unknown fields, duplicate IDs, DoS caps, invalid params)
        for (idx, (tool, args, expected_code)) in [
            ("revcraft_generate_rebar_cage", serde_json::json!({ "p0": [0.0, 0.0, 0.0], "p1": [0.0, 0.0, 3.0], "width_b": 0.4, "height_h": 0.4, "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_generate_rebar_cage", serde_json::json!({ "p0": [0.0, 0.0, 0.0], "p1": [0.0, 0.0, 40.0], "width_b": 0.4, "height_h": 0.4, "stirrup_spacing": 0.05 }), "OUT_OF_RANGE"),
            (
                "revcraft_check_obb_clash",
                serde_json::json!({
                    "elements": [
                        { "id": "DUP", "kind": "aabb", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0] },
                        { "id": "DUP", "kind": "aabb", "min": [2.0, 0.0, 0.0], "max": [3.0, 1.0, 1.0] }
                    ]
                }),
                "INVALID_PARAM_VALUE",
            ),
            (
                "revcraft_check_obb_clash",
                serde_json::json!({
                    "elements": [
                        { "id": "A", "kind": "aabb", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0], "extra": 1 },
                        { "id": "B", "kind": "aabb", "min": [2.0, 0.0, 0.0], "max": [3.0, 1.0, 1.0] }
                    ]
                }),
                "INVALID_PARAMS",
            ),
            ("revcraft_size_mep_segment", serde_json::json!({ "section_kind": "round", "flow_m3_s": 0.5 }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_csi_qto", serde_json::json!({ "cci": 0.0 }), "OUT_OF_RANGE"),
            ("revcraft_compute_csi_qto", serde_json::json!({ "unknown": true }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1250 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase37_formulas_saf_polygon_map_conversion_e2e() {
        let s = spawn_test_studio().await;

        // 1. Auth-before-parse: unauthenticated POST "{}" and malformed JSON "{bad" return 401 on all 4 Phase 37 routes
        for route in [
            "/api/studio/formulas/solve",
            "/api/studio/structural/saf-model",
            "/api/studio/geometry/polygon-analysis",
            "/api/studio/coordination/map-conversion",
        ] {
            for payload in ["{}", "{bad"] {
                let (st, _, _) = http_call(s.addr, Method::POST, route, None, Some(payload)).await;
                assert_eq!(st, StatusCode::UNAUTHORIZED, "{route} must reject unauthenticated requests ({payload}) with 401");
            }
        }

        // 2. #105 Parametric Family Formula Solver (dependent DAG + eval_expr)
        let formula_req = serde_json::json!({
            "values": { "Width": 1.2, "Height": 2.4 },
            "formulas": {
                "Area": "Width * Height",
                "Perimeter": "2 * (Width + Height)",
                "FrameWidth": "if(Width > 1.0, 0.08, 0.05)",
                "ClearArea": "Area - FrameWidth * Perimeter"
            },
            "eval_expr": "sqrt(Area)"
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/formulas/solve", Some(&s.viewer_tok), Some(&formula_req)).await;
        assert_eq!(st, StatusCode::OK, "solve-formulas failed: {}", String::from_utf8_lossy(&body));
        let fj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!((fj["resolved_values"]["Area"].as_f64().unwrap() - 2.88).abs() < 1e-9);
        assert!((fj["resolved_values"]["FrameWidth"].as_f64().unwrap() - 0.08).abs() < 1e-9);
        assert!((fj["eval_result"].as_f64().unwrap() - 2.88_f64.sqrt()).abs() < 1e-9);

        // 3. #106 SAF v2.1.0 Structural Analytical Frame Extractor (gated CSV/Markdown)
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/structural/saf-model", Some(&s.viewer_tok), Some("{}")).await;
        assert_eq!(st, StatusCode::OK, "saf-model default failed: {}", String::from_utf8_lossy(&body));
        let saf_min: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(saf_min["csv_bundle"].is_null());
        assert!(saf_min["markdown"].is_null());
        assert_eq!(saf_min["support_type"], "Pinned");

        let saf_full_req = serde_json::json!({
            "snap_tol_m": 0.05,
            "support_type": "Rigid",
            "include_csv_bundle": true,
            "include_markdown": true
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/structural/saf-model", Some(&s.viewer_tok), Some(&saf_full_req)).await;
        assert_eq!(st, StatusCode::OK, "saf-model full failed: {}", String::from_utf8_lossy(&body));
        let saf_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(saf_j["support_type"], "Rigid");
        assert!(saf_j["csv_bundle"].as_object().unwrap().contains_key("StructuralPointConnection.csv"));
        assert!(saf_j["markdown"].as_str().unwrap().contains("SAF"));

        // 4. #107 2D/3D Polygon Analysis & Watertight Extrusion (L-shaped room + PIP + extrusion)
        let poly_req = serde_json::json!({
            "vertices": [[0.0, 0.0], [6.0, 0.0], [6.0, 2.0], [2.0, 2.0], [2.0, 5.0], [0.0, 5.0]],
            "query_points": [[1.0, 1.0], [4.0, 4.0]],
            "extrude_height_m": 3.0,
            "base_z_m": 0.0
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/polygon-analysis", Some(&s.viewer_tok), Some(&poly_req)).await;
        assert_eq!(st, StatusCode::OK, "polygon-analysis failed: {}", String::from_utf8_lossy(&body));
        let pj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        // L-shape area: 6*2 + 2*3 = 18 m^2; perimeter = 6+2+4+3+2+5 = 22 m; extruded vol = 54 m^3
        assert!((pj["area_m2"].as_f64().unwrap() - 18.0).abs() < 1e-6);
        assert!((pj["perimeter_m"].as_f64().unwrap() - 22.0).abs() < 1e-6);
        assert_eq!(pj["winding"], "CCW");
        assert_eq!(pj["query_results"], serde_json::json!([true, false]));
        assert_eq!(pj["extrusion"]["watertight"], true);
        assert!((pj["extrusion"]["volume_m3"].as_f64().unwrap() - 54.0).abs() < 1e-4);

        // 5. #108 IFC4 Map Conversion (local_to_map + round-trip map_to_local)
        let map_fwd_req = serde_json::json!({
            "direction": "local_to_map",
            "crs_name": "EPSG:32618",
            "eastings": 583960.0,
            "northings": 4507523.0,
            "orthogonal_height": 12.5,
            "x_axis_abscissa": 0.0,
            "x_axis_ordinate": 1.0,
            "scale": 1.0,
            "points": [[10.0, 0.0, 3.0], [0.0, 5.0, 0.0]]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/coordination/map-conversion", Some(&s.viewer_tok), Some(&map_fwd_req)).await;
        assert_eq!(st, StatusCode::OK, "map-conversion fwd failed: {}", String::from_utf8_lossy(&body));
        let mf: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let p0_map = mf["transformed_points"][0].as_array().unwrap();
        // With x_axis=(0,1): E = 583960 + 0*10 - 1*0 = 583960; N = 4507523 + 1*10 + 0*0 = 4507533; H = 15.5
        assert!((p0_map[0].as_f64().unwrap() - 583960.0).abs() < 1e-6);
        assert!((p0_map[1].as_f64().unwrap() - 4507533.0).abs() < 1e-6);
        assert!((p0_map[2].as_f64().unwrap() - 15.5).abs() < 1e-6);

        let map_inv_req = serde_json::json!({
            "direction": "map_to_local",
            "eastings": 583960.0,
            "northings": 4507523.0,
            "orthogonal_height": 12.5,
            "x_axis_abscissa": 0.0,
            "x_axis_ordinate": 1.0,
            "scale": 1.0,
            "points": [[583960.0, 4507533.0, 15.5]]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/coordination/map-conversion", Some(&s.viewer_tok), Some(&map_inv_req)).await;
        assert_eq!(st, StatusCode::OK, "map-conversion inv failed: {}", String::from_utf8_lossy(&body));
        let mi: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let p0_loc = mi["transformed_points"][0].as_array().unwrap();
        assert!((p0_loc[0].as_f64().unwrap() - 10.0).abs() < 1e-6);
        assert!((p0_loc[1].as_f64().unwrap() - 0.0).abs() < 1e-6);
        assert!((p0_loc[2].as_f64().unwrap() - 3.0).abs() < 1e-6);

        // 6. MCP tools/list reports 108 tools including all 4 Phase 37 tools
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1300, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128, "expected 128 MCP tools");
        for name in [
            "revcraft_solve_family_formulas",
            "revcraft_extract_saf_model",
            "revcraft_analyze_polygon_2d",
            "revcraft_transform_map_coordinates",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
        }

        // 7. MCP positive calls across all 4 Phase 37 tools with canonical structuredContent assertions
        for (idx, (tool, args)) in [
            ("revcraft_solve_family_formulas", serde_json::json!({ "values": { "A": 3.0 }, "formulas": { "B": "A * 2 + 1" } })),
            ("revcraft_extract_saf_model", serde_json::json!({ "support_type": "Pinned" })),
            (
                "revcraft_analyze_polygon_2d",
                serde_json::json!({ "vertices": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]], "extrude_height_m": 2.0 }),
            ),
            (
                "revcraft_transform_map_coordinates",
                serde_json::json!({ "direction": "local_to_map", "eastings": 100.0, "northings": 200.0, "points": [[1.0, 2.0, 3.0]] }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1310 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_ne!(j["result"]["isError"], true, "MCP {tool} failed: {j}");
            let sc = &j["result"]["structuredContent"];
            match tool {
                "revcraft_solve_family_formulas" => {
                    assert!((sc["resolved_values"]["B"].as_f64().unwrap() - 7.0).abs() < 1e-9);
                }
                "revcraft_extract_saf_model" => {
                    assert_eq!(sc["support_type"], "Pinned");
                    assert!(sc["csv_bundle"].is_null());
                }
                "revcraft_analyze_polygon_2d" => {
                    assert!((sc["area_m2"].as_f64().unwrap() - 12.0).abs() < 1e-6);
                    assert_eq!(sc["winding"], "CCW");
                    assert!((sc["extrusion"]["volume_m3"].as_f64().unwrap() - 24.0).abs() < 1e-4);
                }
                "revcraft_transform_map_coordinates" => {
                    let pt = sc["transformed_points"][0].as_array().unwrap();
                    assert!((pt[0].as_f64().unwrap() - 101.0).abs() < 1e-6);
                    assert!((pt[1].as_f64().unwrap() - 202.0).abs() < 1e-6);
                    assert!((pt[2].as_f64().unwrap() - 3.0).abs() < 1e-6);
                }
                _ => unreachable!(),
            }
        }

        // 8. Negative & boundary tests (formula cycle/div-zero/dup-key, unknown fields on all 4 tools, collinear degenerate polygon, zero-norm map axis, bad support_type)
        for (idx, (tool, args, expected_code)) in [
            ("revcraft_solve_family_formulas", serde_json::json!({ "formulas": { "A": "B + 1", "B": "A + 1" } }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_family_formulas", serde_json::json!({ "values": { "A": 1.0, "B": 0.0 }, "eval_expr": "A / B" }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_family_formulas", serde_json::json!({ "values": { "A": 1.0, " A ": 2.0 }, "eval_expr": "A" }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_family_formulas", serde_json::json!({ "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_extract_saf_model", serde_json::json!({ "support_type": "Invalid" }), "INVALID_PARAM_VALUE"),
            ("revcraft_extract_saf_model", serde_json::json!({ "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_analyze_polygon_2d", serde_json::json!({ "vertices": [[0.0, 0.0], [1.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_polygon_2d", serde_json::json!({ "vertices": [[0.0, 0.0], [2.0, 0.0], [4.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_polygon_2d", serde_json::json!({ "vertices": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], "extra": 1 }), "UNKNOWN_FIELD"),
            (
                "revcraft_transform_map_coordinates",
                serde_json::json!({ "direction": "local_to_map", "x_axis_abscissa": 0.0, "x_axis_ordinate": 0.0, "points": [[1.0, 0.0, 0.0]] }),
                "INVALID_PARAM_VALUE",
            ),
            (
                "revcraft_transform_map_coordinates",
                serde_json::json!({ "direction": "local_to_map", "points": [[1.0, 0.0, 0.0]], "extra": true }),
                "UNKNOWN_FIELD",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1350 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase38_rc_design_rebar_shape_pipe_loss_envelope_e2e() {
        let s = spawn_test_studio().await;

        // 1. Auth-before-parse: unauthenticated POST "{}" and malformed JSON "{bad" return 401 on all 4 Phase 38 routes
        for route in [
            "/api/studio/structural/member-design",
            "/api/studio/structural/rebar-shape",
            "/api/studio/mep/pipe-headloss",
            "/api/studio/energy/envelope-transfer",
        ] {
            for payload in ["{}", "{bad"] {
                let (st, _, _) = http_call(s.addr, Method::POST, route, None, Some(payload)).await;
                assert_eq!(st, StatusCode::UNAUTHORIZED, "{route} must reject unauthenticated requests ({payload}) with 401");
            }
        }

        // 2. #109 Standalone RC Beam & Tied Column Structural Code Designer (EC2 + ACI 318-19)
        let beam_req = serde_json::json!({
            "member_kind": "beam",
            "design_code": "both",
            "id": "B-101",
            "b_mm": 300.0,
            "h_mm": 600.0,
            "span_mm": 6000.0,
            "cover_mm": 35.0,
            "f_ck_mpa": 30.0,
            "f_yk_mpa": 500.0,
            "main_bar_dia_mm": 20.0,
            "main_bar_count": 4,
            "stirrup_dia_mm": 10.0,
            "stirrup_legs": 2,
            "stirrup_spacing_mm": 150.0,
            "m_ed_knm": 180.0,
            "v_ed_kn": 120.0
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/structural/member-design", Some(&s.viewer_tok), Some(&beam_req)).await;
        assert_eq!(st, StatusCode::OK, "beam design failed: {}", String::from_utf8_lossy(&body));
        let bj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(bj["member_kind"], "beam");
        assert!(bj["ec2_beam"]["m_rd_knm"].as_f64().unwrap() > 180.0);
        assert!(bj["aci_beam"]["phi_mn_knm"].as_f64().unwrap() > 180.0);
        assert!(bj["column"].is_null());

        let col_req = serde_json::json!({
            "member_kind": "column",
            "id": "C-101",
            "b_mm": 400.0,
            "h_mm": 400.0,
            "height_mm": 3600.0,
            "f_ck_mpa": 35.0,
            "f_yk_mpa": 500.0,
            "main_bar_dia_mm": 20.0,
            "main_bar_count": 8
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/structural/member-design", Some(&s.viewer_tok), Some(&col_req)).await;
        assert_eq!(st, StatusCode::OK, "column design failed: {}", String::from_utf8_lossy(&body));
        let cj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(cj["member_kind"], "column");
        assert!(cj["column"]["ec2_n_rd_kn"].as_f64().unwrap() > 1000.0);
        assert!(cj["column"]["aci_phi_pn_max_kn"].as_f64().unwrap() > 1000.0);
        assert!(cj["ec2_beam"].is_null());

        // 3. #110 BS 8666:2020 Parametric Rebar Shape & Cut-Length Calculator (all 7 shape codes)
        for (shape_code, extra_args) in [
            ("00", serde_json::json!({ "a_mm": 2400.0 })),
            ("11", serde_json::json!({ "a_mm": 2400.0, "b_mm": 450.0 })),
            ("21", serde_json::json!({ "a_mm": 400.0, "b_mm": 1200.0, "c_mm": 400.0 })),
            ("51", serde_json::json!({ "a_mm": 250.0, "b_mm": 450.0 })),
            ("63", serde_json::json!({ "a_mm": 250.0, "b_mm": 450.0 })),
            ("custom_seismic_135", serde_json::json!({ "a_mm": 250.0, "b_mm": 450.0, "seismic_hook_ext_mm": 120.0 })),
            ("99", serde_json::json!({ "a_mm": 0.0, "custom_length_mm": 1850.0 })),
        ] {
            let mut rebar_obj = serde_json::json!({
                "member": "Beam B1",
                "bar_mark": "01",
                "steel_grade": "B500B",
                "bar_dia_mm": 16.0,
                "no_of_members": 4,
                "no_in_each": 2,
                "shape_code": shape_code,
                "rounding": "ceil25",
                "strict_bs8666": true
            });
            for (k, v) in extra_args.as_object().unwrap() {
                rebar_obj[k] = v.clone();
            }
            let (st, _, body) =
                http_call(s.addr, Method::POST, "/api/studio/structural/rebar-shape", Some(&s.viewer_tok), Some(&rebar_obj.to_string()))
                    .await;
            assert_eq!(st, StatusCode::OK, "rebar shape {shape_code} failed: {}", String::from_utf8_lossy(&body));
            let rj: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(rj["row"]["total_no"], 8);
            assert!((rj["mandrel"]["min_mandrel_diameter_mm"].as_f64().unwrap() - 64.0).abs() < 1e-6);
            assert!(rj["row"]["cut_length_mm"].as_f64().unwrap() >= rj["row"]["raw_length_mm"].as_f64().unwrap());
            assert!(rj["row"]["total_mass_kg"].as_f64().unwrap() > 0.0);
        }

        // 4. #111 Darcy-Weisbach / Swamee-Jain Hydraulic Pipe Headloss Calculator (turbulent, transitional, laminar, zero, negative)
        let pipe_req = serde_json::json!({
            "segments": [
                { "id": "P-TURB", "flow_l_s": 12.0, "length_m": 40.0, "diameter_mm": 100.0, "roughness_mm": 0.045, "minor_loss_k": 1.5 },
                { "id": "P-TRANS", "flow_l_s": 0.12, "length_m": 15.0, "diameter_mm": 50.0, "roughness_mm": 0.0015, "minor_loss_k": 0.0 },
                { "id": "P-LAM", "flow_l_s": 0.05, "length_m": 10.0, "diameter_mm": 50.0, "roughness_mm": 0.0015, "minor_loss_k": 0.0 },
                { "id": "P-ZERO", "flow_l_s": 0.0, "length_m": 10.0, "diameter_mm": 50.0, "roughness_mm": 0.0015, "minor_loss_k": 0.0 },
                { "id": "P-NEG", "flow_l_s": -8.0, "length_m": 20.0, "diameter_mm": 100.0, "roughness_mm": 0.045, "minor_loss_k": 0.5 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/pipe-headloss", Some(&s.viewer_tok), Some(&pipe_req)).await;
        assert_eq!(st, StatusCode::OK, "pipe headloss failed: {}", String::from_utf8_lossy(&body));
        let pj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pj["segment_count"], 5);
        assert_eq!(pj["segments"][0]["flow_regime"], "turbulent");
        assert_eq!(pj["segments"][1]["flow_regime"], "transitional");
        assert_eq!(pj["segments"][2]["flow_regime"], "laminar");
        assert_eq!(pj["segments"][3]["headloss_m"], 0.0);
        assert!(pj["segments"][4]["headloss_m"].as_f64().unwrap() < 0.0);
        assert!(pj["total_headloss_m"].as_f64().unwrap() > pj["net_signed_headloss_m"].as_f64().unwrap());

        // 5. #112 EN ISO 52016 Building Envelope Heat Transfer & NYCECC/ASHRAE Compliance Analyzer (pass, fail, zero-wall WWR)
        let env_req = serde_json::json!({
            "preset": "nycecc2020_zone4a",
            "floor_area_m2": 200.0,
            "volume_m3": 600.0,
            "roof": { "area_m2": 200.0, "u_w_m2k": 0.15 },
            "ground_floor": { "area_m2": 200.0, "u_w_m2k": 0.25 },
            "net_walls": { "area_m2": 140.0, "u_w_m2k": 0.30 },
            "glazing": { "area_m2": 40.0, "u_w_m2k": 1.50 },
            "bridges": [{ "length_m": 60.0, "psi_w_mk": 0.08 }],
            "ach_mech": 0.6,
            "eta_hr": 0.75,
            "ach_inf": 0.15,
            "c_m_j_k": 33000000.0
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/energy/envelope-transfer", Some(&s.viewer_tok), Some(&env_req)).await;
        assert_eq!(st, StatusCode::OK, "envelope transfer failed: {}", String::from_utf8_lossy(&body));
        let ej: serde_json::Value = serde_json::from_slice(&body).unwrap();
        // H_tr = 200*0.15 + 200*0.25 + 140*0.30 + 40*1.50 + 60*0.08 = 30 + 50 + 42 + 60 + 4.8 = 186.8 W/K
        assert!((ej["h_tr_w_k"].as_f64().unwrap() - 186.8).abs() < 1e-6);
        // H_ve = 1200 * (600 * (0.6*(1-0.75) + 0.15) / 3600) = 1200 * (600 * 0.30 / 3600) = 60.0 W/K
        assert!((ej["h_ve_w_k"].as_f64().unwrap() - 60.0).abs() < 1e-6);
        assert_eq!(ej["compliance"]["all_pass"], true);

        // Failing compliance + zero-wall WWR edge case
        let env_fail_req = serde_json::json!({
            "preset": "ashrae901_zone4a",
            "floor_area_m2": 100.0,
            "volume_m3": 300.0,
            "roof": { "area_m2": 100.0, "u_w_m2k": 0.90 },
            "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.80 },
            "net_walls": { "area_m2": 0.0, "u_w_m2k": 0.90 },
            "glazing": { "area_m2": 0.0, "u_w_m2k": 3.50 }
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/energy/envelope-transfer", Some(&s.viewer_tok), Some(&env_fail_req)).await;
        assert_eq!(st, StatusCode::OK, "envelope fail-compliance check failed: {}", String::from_utf8_lossy(&body));
        let efj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(efj["wwr_pct"], 0.0);
        assert_eq!(efj["compliance"]["all_pass"], false);

        // Authenticated HTTP 400 validation parity on all 4 REST routes
        for (route, bad_body) in [
            ("/api/studio/structural/member-design", serde_json::json!({ "member_kind": "column", "m_ed_knm": 100.0 })),
            (
                "/api/studio/structural/rebar-shape",
                serde_json::json!({ "shape_code": "11", "bar_dia_mm": 16.0, "a_mm": 1000.0, "b_mm": 300.0, "r_override_mm": 0.0 }),
            ),
            (
                "/api/studio/mep/pipe-headloss",
                serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 50.0, "roughness_mm": 5.0 }] }),
            ),
            (
                "/api/studio/energy/envelope-transfer",
                serde_json::json!({ "floor_area_m2": 100.0, "volume_m3": 300.0, "roof": { "area_m2": 0.0, "u_w_m2k": 0.2 }, "ground_floor": { "area_m2": 0.0, "u_w_m2k": 0.2 }, "net_walls": { "area_m2": 0.0, "u_w_m2k": 0.3 }, "glazing": { "area_m2": 0.0, "u_w_m2k": 1.5 } }),
            ),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, route, Some(&s.viewer_tok), Some(&bad_body.to_string())).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{route} must return 400 on invalid input");
        }

        // 6. MCP tools/list exposes all 112 tools including Phase 38
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1400, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let lj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = lj["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        for name in [
            "revcraft_design_rc_member",
            "revcraft_calculate_rebar_shape",
            "revcraft_calculate_pipe_headloss",
            "revcraft_analyze_envelope_transfer",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
        }

        // 7. MCP positive calls across all 4 Phase 38 tools with canonical structuredContent assertions
        for (idx, (tool, args)) in [
            (
                "revcraft_design_rc_member",
                serde_json::json!({ "member_kind": "beam", "design_code": "aci318", "b_mm": 300.0, "h_mm": 500.0, "span_mm": 5000.0 }),
            ),
            (
                "revcraft_calculate_rebar_shape",
                serde_json::json!({ "shape_code": "00", "bar_dia_mm": 12.0, "a_mm": 3000.0, "no_of_members": 2, "no_in_each": 5 }),
            ),
            (
                "revcraft_calculate_pipe_headloss",
                serde_json::json!({ "segments": [{ "id": "S1", "flow_l_s": 5.0, "length_m": 25.0, "diameter_mm": 80.0 }] }),
            ),
            (
                "revcraft_analyze_envelope_transfer",
                serde_json::json!({
                    "preset": "ashrae901_zone4a",
                    "floor_area_m2": 100.0,
                    "volume_m3": 300.0,
                    "roof": { "area_m2": 100.0, "u_w_m2k": 0.16 },
                    "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.28 },
                    "net_walls": { "area_m2": 80.0, "u_w_m2k": 0.32 },
                    "glazing": { "area_m2": 20.0, "u_w_m2k": 1.80 }
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1410 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_ne!(j["result"]["isError"], true, "MCP {tool} failed: {j}");
            let sc = &j["result"]["structuredContent"];
            match tool {
                "revcraft_design_rc_member" => {
                    assert_eq!(sc["member_kind"], "beam");
                    assert!(sc["aci_beam"]["phi_mn_knm"].as_f64().unwrap() > 0.0);
                    assert!(sc["ec2_beam"].is_null());
                }
                "revcraft_calculate_rebar_shape" => {
                    assert_eq!(sc["row"]["shape_code"], "00");
                    assert_eq!(sc["row"]["total_no"], 10);
                    assert!((sc["row"]["cut_length_mm"].as_f64().unwrap() - 3000.0).abs() < 1e-6);
                }
                "revcraft_calculate_pipe_headloss" => {
                    assert_eq!(sc["segment_count"], 1);
                    assert!(sc["total_headloss_m"].as_f64().unwrap() > 0.0);
                }
                "revcraft_analyze_envelope_transfer" => {
                    assert_eq!(sc["compliance"]["all_pass"], true);
                    assert!(sc["h_tot_w_k"].as_f64().unwrap() > 0.0);
                }
                _ => unreachable!(),
            }
        }

        // 8. Negative & boundary MCP tests (invalid enum/ranges, caps, dup IDs, narrow beam, column loads, top-level & nested UNKNOWN_FIELD)
        let too_many_pipes: Vec<serde_json::Value> =
            (0..65).map(|i| serde_json::json!({ "id": format!("P{i}"), "flow_l_s": 1.0, "length_m": 10.0, "diameter_mm": 50.0 })).collect();
        let too_many_bridges: Vec<serde_json::Value> = (0..129).map(|_| serde_json::json!({ "length_m": 5.0, "psi_w_mk": 0.05 })).collect();
        for (idx, (tool, args, expected_code)) in [
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "slab" }), "INVALID_PARAM_VALUE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "beam", "cover_mm": 500.0, "h_mm": 400.0 }), "OUT_OF_RANGE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "beam", "cover_mm": 140.0, "h_mm": 180.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "beam", "b_mm": 100.0, "cover_mm": 50.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "column", "design_code": "aci318" }), "INVALID_PARAM_VALUE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "column", "m_ed_knm": 100.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_design_rc_member", serde_json::json!({ "member_kind": "beam", "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_calculate_rebar_shape", serde_json::json!({ "shape_code": "77", "bar_dia_mm": 16.0, "a_mm": 1000.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_rebar_shape", serde_json::json!({ "shape_code": "11", "bar_dia_mm": 16.0, "a_mm": 1000.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_rebar_shape", serde_json::json!({ "shape_code": "11", "bar_dia_mm": 16.0, "a_mm": 1000.0, "b_mm": 300.0, "r_override_mm": 0.0 }), "OUT_OF_RANGE"),
            ("revcraft_calculate_rebar_shape", serde_json::json!({ "shape_code": "00", "bar_dia_mm": 16.0, "a_mm": 1000.0, "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": too_many_pipes }), "OUT_OF_RANGE"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 0.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 50.0, "roughness_mm": 5.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 50.0 }, { "id": "P1", "flow_l_s": 3.0, "length_m": 5.0, "diameter_mm": 50.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 50.0 }], "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_calculate_pipe_headloss", serde_json::json!({ "segments": [{ "id": "P1", "flow_l_s": 5.0, "length_m": 10.0, "diameter_mm": 50.0, "nested_extra": 1 }] }), "UNKNOWN_FIELD"),
            ("revcraft_analyze_envelope_transfer", serde_json::json!({ "preset": "invalid_code", "floor_area_m2": 100.0, "volume_m3": 300.0, "roof": { "area_m2": 100.0, "u_w_m2k": 0.15 }, "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 80.0, "u_w_m2k": 0.30 }, "glazing": { "area_m2": 20.0, "u_w_m2k": 1.50 } }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_envelope_transfer", serde_json::json!({ "preset": "nycecc2020_zone4a", "floor_area_m2": 100.0, "volume_m3": 300.0, "roof": { "area_m2": 100.0, "u_w_m2k": 0.15 }, "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 80.0, "u_w_m2k": 0.30 }, "glazing": { "area_m2": 20.0, "u_w_m2k": 1.50 }, "bridges": too_many_bridges }), "OUT_OF_RANGE"),
            ("revcraft_analyze_envelope_transfer", serde_json::json!({ "preset": "nycecc2020_zone4a", "floor_area_m2": 100.0, "volume_m3": 300.0, "roof": { "area_m2": 100.0, "u_w_m2k": 0.15 }, "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 80.0, "u_w_m2k": 0.30 }, "glazing": { "area_m2": 20.0, "u_w_m2k": 1.50 }, "extra": true }), "UNKNOWN_FIELD"),
            ("revcraft_analyze_envelope_transfer", serde_json::json!({ "preset": "nycecc2020_zone4a", "floor_area_m2": 100.0, "volume_m3": 300.0, "roof": { "area_m2": 100.0, "u_w_m2k": 0.15, "nested_extra": true }, "ground_floor": { "area_m2": 100.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 80.0, "u_w_m2k": 0.30 }, "glazing": { "area_m2": 20.0, "u_w_m2k": 1.50 } }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1450 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase39_voxel_downsample_monthly_energy_duct_equiv_arc3pt_e2e() {
        let s = spawn_test_studio().await;

        // 0. Unauthenticated 401 on all 4 Phase 39 REST routes
        for path in [
            "/api/studio/pointcloud/downsample",
            "/api/studio/energy/monthly-simulation",
            "/api/studio/mep/duct-equivalence",
            "/api/studio/geometry/arc-3pt",
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, None, Some("{}")).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // 1. #113 Voxel point-cloud downsampling (structured points + ASCII XYZ/PTS)
        let pc_req = serde_json::json!({
            "voxel_size_m": 0.5,
            "points": [
                [0.1, 0.1, 0.1],
                [0.2, 0.2, 0.2],
                [0.3, 0.3, 0.3],
                [2.1, 2.1, 2.1],
                [2.3, 2.3, 2.3]
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/pointcloud/downsample", Some(&s.viewer_tok), Some(&pc_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let pc_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pc_j["input_point_count"], 5);
        assert_eq!(pc_j["output_point_count"], 2);
        assert!(pc_j["reduction_ratio"].as_f64().unwrap() > 0.5);

        let pc_ascii_req = serde_json::json!({
            "voxel_size_m": 1.0,
            "ascii_xyz": "3\n# sample PTS\n0.1 0.1 0.1 100\n0.4 0.4 0.4 120\n5.2 5.2 5.2 200\n"
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/pointcloud/downsample", Some(&s.viewer_tok), Some(&pc_ascii_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let pc_ascii_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pc_ascii_j["source_format"], "ASCII PTS");
        assert_eq!(pc_ascii_j["input_point_count"], 3);
        assert_eq!(pc_ascii_j["output_point_count"], 2);

        // 2. #114 EN ISO 52016 12-month building energy simulation (NYC Zone 4A preset + custom months)
        let energy_req = serde_json::json!({
            "climate_preset": "nyc_zone4a",
            "floor_area_m2": 1000.0,
            "volume_m3": 3500.0,
            "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 },
            "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 },
            "net_walls": { "area_m2": 600.0, "u_w_m2k": 0.28 },
            "glazing": { "area_m2": 200.0, "u_w_m2k": 1.50 },
            "ach_mech": 0.6,
            "eta_hr": 0.75,
            "ach_inf": 0.15
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/energy/monthly-simulation", Some(&s.viewer_tok), Some(&energy_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let en_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(en_j["months"].as_array().unwrap().len(), 12);
        assert_eq!(en_j["is_full_year"], true);
        assert!(en_j["annual_heating_need_kwh"].as_f64().unwrap() > 0.0);
        assert!(en_j["annual_cooling_need_kwh"].as_f64().unwrap() > 0.0);
        assert!(en_j["eui_kwh_m2_yr"].as_f64().unwrap() > 0.0);
        assert!(en_j["eui_kbtu_ft2_yr"].as_f64().unwrap() > 0.0);
        assert_eq!(en_j["peak_heating_month"], 1);
        assert_eq!(en_j["peak_cooling_month"], 7);

        let custom_months_req = serde_json::json!({
            "floor_area_m2": 200.0,
            "volume_m3": 600.0,
            "roof": { "area_m2": 200.0, "u_w_m2k": 0.16 },
            "ground_floor": { "area_m2": 200.0, "u_w_m2k": 0.25 },
            "net_walls": { "area_m2": 180.0, "u_w_m2k": 0.30 },
            "glazing": { "area_m2": 40.0, "u_w_m2k": 1.60 },
            "months": [
                { "month": 1, "hours": 744.0, "t_ext_c": -2.0, "q_sol_kwh": 300.0, "q_plug_kwh": 200.0, "q_light_kwh": 150.0 },
                { "month": 7, "hours": 744.0, "t_ext_c": 28.0, "q_sol_kwh": 1800.0, "q_plug_kwh": 200.0, "q_light_kwh": 150.0 }
            ]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/energy/monthly-simulation", Some(&s.viewer_tok), Some(&custom_months_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let en_custom_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(en_custom_j["months"].as_array().unwrap().len(), 2);
        assert_eq!(en_custom_j["is_full_year"], false);

        // Zero-cooling single cold month -> peak_cooling_month must be null (not 0)
        let cold_only_req = serde_json::json!({
            "floor_area_m2": 200.0,
            "volume_m3": 600.0,
            "roof": { "area_m2": 200.0, "u_w_m2k": 0.16 },
            "ground_floor": { "area_m2": 200.0, "u_w_m2k": 0.25 },
            "net_walls": { "area_m2": 180.0, "u_w_m2k": 0.30 },
            "glazing": { "area_m2": 40.0, "u_w_m2k": 1.60 },
            "phi_int_w_m2": 0.0,
            "months": [
                { "month": 1, "hours": 744.0, "t_ext_c": -15.0, "q_sol_kwh": 0.0, "q_plug_kwh": 0.0, "q_light_kwh": 0.0 }
            ]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/energy/monthly-simulation", Some(&s.viewer_tok), Some(&cold_only_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let en_cold_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(en_cold_j["is_full_year"], false);
        assert_eq!(en_cold_j["peak_heating_month"], 1);
        assert!(en_cold_j["peak_cooling_month"].is_null(), "expected null peak_cooling_month: {en_cold_j}");

        // 3. #115 ASHRAE Huebscher rectangular-to-round duct equivalence
        let duct_req = serde_json::json!({
            "ducts": [
                { "id": "D-MAIN", "width_mm": 600.0, "height_mm": 300.0, "airflow_m3_s": 1.2 },
                { "id": "D-FLAT", "width_mm": 1000.0, "height_mm": 200.0 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/duct-equivalence", Some(&s.viewer_tok), Some(&duct_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let duct_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(duct_j["duct_count"], 2);
        let d0 = &duct_j["ducts"][0];
        assert!((d0["aspect_ratio"].as_f64().unwrap() - 2.0).abs() < 1e-6);
        assert_eq!(d0["aspect_ratio_ok"], true);
        assert!(d0["huebscher_equiv_diameter_mm"].as_f64().unwrap() > 450.0);
        assert!(d0["velocity_m_s"].as_f64().unwrap() > 6.0);
        let d1 = &duct_j["ducts"][1];
        assert!((d1["aspect_ratio"].as_f64().unwrap() - 5.0).abs() < 1e-6);
        assert_eq!(d1["aspect_ratio_ok"], false);
        assert!(d1["velocity_m_s"].is_null());

        // 4. #116 3-point circular arc & curved wall face sampler
        let arc_req = serde_json::json!({
            "start": [10.0, 0.0],
            "mid": [0.0, 10.0],
            "end": [-10.0, 0.0],
            "thickness_m": 0.30,
            "max_chord_err_m": 0.02
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/geometry/arc-3pt", Some(&s.viewer_tok), Some(&arc_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let arc_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!((arc_j["radius_m"].as_f64().unwrap() - 10.0).abs() < 1e-6);
        assert!((arc_j["sweep_deg"].as_f64().unwrap() - 180.0).abs() < 1e-5);
        assert!((arc_j["arc_length_m"].as_f64().unwrap() - std::f64::consts::PI * 10.0).abs() < 1e-4);
        assert_eq!(arc_j["is_ccw"], true);
        assert!(arc_j["left_face_points"].as_array().unwrap().len() >= 3);
        assert!(arc_j["right_face_points"].as_array().unwrap().len() >= 3);

        // 5. Authenticated HTTP 400 validation parity on all 4 REST routes
        for (path, bad_body) in [
            ("/api/studio/pointcloud/downsample", r#"{"voxel_size_m":0.5}"#),
            (
                "/api/studio/energy/monthly-simulation",
                r#"{"floor_area_m2":100,"volume_m3":300,"roof":{"area_m2":100,"u_w_m2k":0.15},"ground_floor":{"area_m2":100,"u_w_m2k":0.25},"net_walls":{"area_m2":80,"u_w_m2k":0.30},"glazing":{"area_m2":20,"u_w_m2k":1.50},"t_set_heat_c":26.0,"t_set_cool_c":20.0}"#,
            ),
            ("/api/studio/mep/duct-equivalence", r#"{"ducts":[]}"#),
            ("/api/studio/geometry/arc-3pt", r#"{"start":[0,0],"mid":[5,0],"end":[10,0]}"#),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(bad_body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 on {path}");
        }

        // 6. MCP tools/list discovers all 116 tools including #113-#116
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1500, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        for name in [
            "revcraft_downsample_point_cloud",
            "revcraft_simulate_monthly_energy",
            "revcraft_calculate_duct_equivalence",
            "revcraft_resolve_arc_3pt",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing Phase 39 MCP tool {name}");
        }

        // 7. MCP tools/call happy paths (all 4 tools)
        for (idx, (tool, args)) in [
            (
                "revcraft_downsample_point_cloud",
                serde_json::json!({ "voxel_size_m": 0.5, "points": [[0.0, 0.0, 0.0], [0.1, 0.1, 0.1], [2.0, 0.0, 0.0]] }),
            ),
            (
                "revcraft_simulate_monthly_energy",
                serde_json::json!({
                    "climate_preset": "nyc_zone4a",
                    "floor_area_m2": 500.0,
                    "volume_m3": 1500.0,
                    "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 },
                    "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 },
                    "net_walls": { "area_m2": 320.0, "u_w_m2k": 0.28 },
                    "glazing": { "area_m2": 80.0, "u_w_m2k": 1.50 }
                }),
            ),
            (
                "revcraft_calculate_duct_equivalence",
                serde_json::json!({ "ducts": [{ "id": "D1", "width_mm": 400.0, "height_mm": 250.0, "airflow_m3_s": 0.5 }] }),
            ),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [5.0, 0.0], "mid": [0.0, 5.0], "end": [-5.0, 0.0] })),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1510 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
            assert!(j["result"]["structuredContent"].is_object());
        }

        // 8. MCP tools/call negative / boundary cases
        let too_many_ducts: Vec<_> =
            (0..65).map(|i| serde_json::json!({ "id": format!("D{i}"), "width_mm": 400.0, "height_mm": 250.0 })).collect();
        let oversized_ascii = "0 0 0\n".repeat(66_000); // > 384 KiB (393,216 B)
        for (idx, (tool, args, expected_code)) in [
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.5 }), "INVALID_PARAM_VALUE"),
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.5, "points": [[0.0, 0.0, 0.0]], "ascii_xyz": "0 0 0" }), "INVALID_PARAM_VALUE"),
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.0, "points": [[0.0, 0.0, 0.0]] }), "OUT_OF_RANGE"),
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.5, "points": [[1_000_001.0, 0.0, 0.0]] }), "OUT_OF_RANGE"),
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.5, "ascii_xyz": oversized_ascii }), "OUT_OF_RANGE"),
            ("revcraft_downsample_point_cloud", serde_json::json!({ "voxel_size_m": 0.5, "points": [[0.0, 0.0, 0.0]], "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_simulate_monthly_energy", serde_json::json!({ "climate_preset": "nyc_zone4a", "floor_area_m2": 500.0, "volume_m3": 1500.0, "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 }, "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 320.0, "u_w_m2k": 0.28 }, "glazing": { "area_m2": 80.0, "u_w_m2k": 1.50 }, "months": [{ "month": 1, "hours": 744.0, "t_ext_c": 0.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_simulate_monthly_energy", serde_json::json!({ "floor_area_m2": 500.0, "volume_m3": 1500.0, "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 }, "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 320.0, "u_w_m2k": 0.28 }, "glazing": { "area_m2": 80.0, "u_w_m2k": 1.50 }, "t_set_heat_c": 26.0, "t_set_cool_c": 20.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_simulate_monthly_energy", serde_json::json!({ "floor_area_m2": 500.0, "volume_m3": 1500.0, "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 }, "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 320.0, "u_w_m2k": 0.28 }, "glazing": { "area_m2": 80.0, "u_w_m2k": 1.50 }, "months": [{ "month": 1, "hours": 744.0, "t_ext_c": 0.0 }, { "month": 1, "hours": 744.0, "t_ext_c": 1.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_simulate_monthly_energy", serde_json::json!({ "floor_area_m2": 500.0, "volume_m3": 1500.0, "roof": { "area_m2": 500.0, "u_w_m2k": 0.16 }, "ground_floor": { "area_m2": 500.0, "u_w_m2k": 0.25 }, "net_walls": { "area_m2": 320.0, "u_w_m2k": 0.28 }, "glazing": { "area_m2": 80.0, "u_w_m2k": 1.50 }, "extra": 1 }), "UNKNOWN_FIELD"),
            ("revcraft_calculate_duct_equivalence", serde_json::json!({ "ducts": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_duct_equivalence", serde_json::json!({ "ducts": too_many_ducts }), "OUT_OF_RANGE"),
            ("revcraft_calculate_duct_equivalence", serde_json::json!({ "ducts": [{ "id": "D1", "width_mm": 400.0, "height_mm": 250.0 }, { "id": "D1", "width_mm": 300.0, "height_mm": 200.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_duct_equivalence", serde_json::json!({ "ducts": [{ "id": "D1", "width_mm": 400.0, "height_mm": 250.0, "nested_extra": 1 }] }), "UNKNOWN_FIELD"),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [0.0, 0.0], "mid": [5.0, 0.0], "end": [10.0, 0.0] }), "INVALID_PARAM_VALUE"),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [10.0, 0.0], "mid": [-10.0, 0.0], "end": [9.99847695, -0.17452406] }), "OUT_OF_RANGE"),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [1.0, 0.0], "mid": [0.0, 1.0], "end": [-1.0, 0.0], "thickness_m": 2.0 }), "INVALID_PARAM_VALUE"),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [1_000_001.0, 0.0], "mid": [0.0, 5.0], "end": [-5.0, 0.0] }), "OUT_OF_RANGE"),
            ("revcraft_resolve_arc_3pt", serde_json::json!({ "start": [5.0, 0.0], "mid": [0.0, 5.0], "end": [-5.0, 0.0], "extra": 1 }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1550 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase40_ifc_guid_grid_stations_mep_topology_dim_chain_e2e() {
        let s = spawn_test_studio().await;

        // 0. Unauthenticated 401 on all 4 Phase 40 REST routes
        for path in [
            "/api/studio/ifc/guid",
            "/api/studio/geometry/grid-stations",
            "/api/studio/mep/system-topology",
            "/api/studio/geometry/dimension-chain",
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, None, Some("{}")).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // 1. #117 Deterministic IFC4/IFC4X3 22-char Base64 GlobalId Generator & Validator
        let guid_req = serde_json::json!({
            "doc_guid": "550e8400-e29b-41d4-a716-446655440000",
            "items": [
                { "tag": "WALL", "element_id": 1001 },
                { "tag": "DOOR", "element_id": 2002 }
            ],
            "validate_guids": ["2O2Fr$t4X7Zf8NOew3FLOH", "invalid-short", "4O2Fr$t4X7Zf8NOew3FLOH"]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/guid", Some(&s.viewer_tok), Some(&guid_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let gj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(gj["generated"].as_array().unwrap().len(), 2);
        let g0 = gj["generated"][0]["ifc_guid"].as_str().unwrap();
        assert_eq!(g0.len(), 22);
        assert_eq!(gj["generated"][0]["uuid"].as_str().unwrap().len(), 36);
        assert_eq!(gj["validations"].as_array().unwrap().len(), 3);
        assert_eq!(gj["validations"][0]["valid"], true);
        assert_eq!(gj["validations"][0]["uuid"].as_str().unwrap().len(), 36);
        assert_eq!(gj["validations"][1]["valid"], false);
        assert_eq!(gj["validations"][2]["valid"], false); // leading '4' exceeds 128-bit IFC GUID max ('0'..'3')

        // 1b. #117 Validate-only without doc_guid (happy path)
        let val_only = serde_json::json!({ "validate_guids": [g0] }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/guid", Some(&s.viewer_tok), Some(&val_only)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let vj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(vj["generated"].as_array().unwrap().len(), 0);
        assert_eq!(vj["validations"][0]["valid"], true);

        // 2. #118 Curtain Wall / Facade Parametric Grid Station Layout Calculator
        for (layout_req, exp_bays) in [
            (serde_json::json!({ "span_m": 12.0, "layout": "fixed_number", "count": 4 }), 4usize),
            (serde_json::json!({ "span_m": 10.0, "layout": "maximum_spacing", "spacing_m": 1.8 }), 6usize),
            (serde_json::json!({ "span_m": 10.0, "layout": "fixed_distance", "spacing_m": 3.0 }), 5usize),
        ] {
            let (st, _, body) =
                http_call(s.addr, Method::POST, "/api/studio/geometry/grid-stations", Some(&s.viewer_tok), Some(&layout_req.to_string()))
                    .await;
            assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            let grj: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(grj["bay_count"].as_u64().unwrap() as usize, exp_bays, "layout={layout_req}: {grj}");
            assert_eq!(grj["stations_m"].as_array().unwrap().len(), exp_bays + 1);
            assert!((grj["stations_m"][0].as_f64().unwrap() - 0.0).abs() < 1e-9);
            assert!((grj["stations_m"][exp_bays].as_f64().unwrap() - layout_req["span_m"].as_f64().unwrap()).abs() < 1e-6);
        }

        // 3. #119 MEP System Topology & Connectivity Graph Analyzer (tree + cycle + orphan)
        let topo_req = serde_json::json!({
            "system_id": 10,
            "name": "CHW-Supply-Loop",
            "member_ids": [1, 2, 3, 4],
            "edges": [
                { "from_element_id": 1, "to_element_id": 2, "flow_l_s": 5.0 },
                { "from_element_id": 2, "to_element_id": 3, "flow_l_s": 5.0 },
                { "from_element_id": 3, "to_element_id": 1, "flow_l_s": 5.0 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/system-topology", Some(&s.viewer_tok), Some(&topo_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let tj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(tj["member_count"], 4);
        assert_eq!(tj["edge_count"], 3);
        assert_eq!(tj["connected_components"], 2);
        assert_eq!(tj["has_cycle"], true);
        assert_eq!(tj["is_fully_connected"], false);
        assert_eq!(tj["is_connected_tree"], false);
        assert_eq!(tj["orphan_member_ids"], serde_json::json!([4]));
        assert!((tj["total_edge_flow_l_s"].as_f64().unwrap() - 15.0).abs() < 1e-6);

        // Clean tree topology
        let tree_req = serde_json::json!({
            "system_id": 11,
            "name": "SA-Branch",
            "member_ids": [1, 2, 3],
            "edges": [
                { "from_element_id": 1, "to_element_id": 2, "flow_l_s": 2.5 },
                { "from_element_id": 2, "to_element_id": 3, "flow_l_s": 1.5 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/system-topology", Some(&s.viewer_tok), Some(&tree_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let trj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(trj["connected_components"], 1);
        assert_eq!(trj["has_cycle"], false);
        assert_eq!(trj["is_fully_connected"], true);
        assert_eq!(trj["is_connected_tree"], true);
        assert_eq!(trj["orphan_member_ids"], serde_json::json!([]));

        // Single-member degenerate tree (1 member, 0 edges -> 1 component, is_connected_tree == true)
        let single_req = serde_json::json!({
            "system_id": 12,
            "name": "Solo-Unit",
            "member_ids": [1],
            "edges": []
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/mep/system-topology", Some(&s.viewer_tok), Some(&single_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let sj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sj["connected_components"], 1);
        assert_eq!(sj["is_fully_connected"], true);
        assert_eq!(sj["is_connected_tree"], true);
        assert_eq!(sj["has_cycle"], false);

        // 4. #120 3D Dimension Chain Distance & Equality (EQ) Calculator
        let dim_req = serde_json::json!({
            "direction": [2.0, 0.0, 0.0],
            "points_m": [
                [0.0, 0.0, 0.0],
                [3.0, 0.5, 0.0],
                [6.0, -0.5, 1.0],
                [9.0, 0.0, 0.0]
            ],
            "eq_tolerance_m": 0.001
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/dimension-chain", Some(&s.viewer_tok), Some(&dim_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let dj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(dj["segment_count"], 3);
        assert!((dj["total_length_m"].as_f64().unwrap() - 9.0).abs() < 1e-6);
        assert_eq!(dj["is_equal_spacing"], true);
        assert_eq!(dj["unit_direction"], serde_json::json!([1.0, 0.0, 0.0]));

        // #120 Non-EQ + custom eq_tolerance_m threshold boundary
        let dim_neq = serde_json::json!({
            "direction": [1.0, 0.0, 0.0],
            "points_m": [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [6.005, 0.0, 0.0]],
            "eq_tolerance_m": 0.001
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/dimension-chain", Some(&s.viewer_tok), Some(&dim_neq)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let dnj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(dnj["is_equal_spacing"], false);

        let dim_eq_loose = serde_json::json!({
            "direction": [1.0, 0.0, 0.0],
            "points_m": [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [6.005, 0.0, 0.0]],
            "eq_tolerance_m": 0.01
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/dimension-chain", Some(&s.viewer_tok), Some(&dim_eq_loose)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let dlj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(dlj["is_equal_spacing"], true);

        // 5. Authenticated HTTP 400 validation parity on all 4 REST routes
        for (path, bad_body) in [
            ("/api/studio/ifc/guid", r#"{"doc_guid":"abc"}"#),
            ("/api/studio/geometry/grid-stations", r#"{"span_m":10.0,"layout":"fixed_number"}"#),
            ("/api/studio/mep/system-topology", r#"{"system_id":1,"name":"S","member_ids":[],"edges":[]}"#),
            ("/api/studio/geometry/dimension-chain", r#"{"direction":[0,0,0],"points_m":[[0,0,0],[1,0,0]]}"#),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(bad_body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 on {path}");
        }

        // 6. MCP tools/list discovers all 120 tools including #117-#120
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1600, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        for name in [
            "revcraft_generate_ifc_guid",
            "revcraft_compute_grid_stations",
            "revcraft_analyze_mep_topology",
            "revcraft_compute_dimension_chain",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing Phase 40 MCP tool {name}");
        }

        // 7. MCP tools/call happy paths (all 4 tools)
        for (idx, (tool, args)) in [
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "items": [{ "tag": "BEAM", "element_id": 42 }] })),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 8.0, "layout": "fixed_number", "count": 4 })),
            (
                "revcraft_analyze_mep_topology",
                serde_json::json!({
                    "system_id": 1,
                    "name": "HW-1",
                    "member_ids": [10, 20],
                    "edges": [{ "from_element_id": 10, "to_element_id": 20, "flow_l_s": 3.0 }]
                }),
            ),
            (
                "revcraft_compute_dimension_chain",
                serde_json::json!({ "direction": [0.0, 1.0, 0.0], "points_m": [[0.0, 0.0, 0.0], [0.0, 2.5, 0.0], [0.0, 6.0, 0.0]] }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1610 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
            assert!(j["result"]["structuredContent"].is_object());
        }

        // 8. MCP tools/call negative / boundary cases (full Axis 5 matrix across #117-#120)
        for (idx, (tool, args, expected_code)) in [
            // #117 negative matrix
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40" }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "items": [{ "tag": "WALL", "element_id": 1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "validate_guids": ["2O2Fr$t4X7Zf8NOew3FLOH"] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "items": [{ "tag": "WALL", "element_id": 0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "items": [{ "tag": "\tWALL", "element_id": 1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "items": [{ "tag": "WALL", "element_id": 1, "nested_extra": 1 }] }), "UNKNOWN_FIELD"),
            ("revcraft_generate_ifc_guid", serde_json::json!({ "doc_guid": "doc-40", "items": [{ "tag": "WALL", "element_id": 1 }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #118 negative matrix
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_number" }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_number", "spacing_m": 1.5 }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "maximum_spacing" }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "maximum_spacing", "spacing_m": 1.5, "count": 4 }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_distance" }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_distance", "spacing_m": 1.5, "count": 4 }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "bogus_layout", "count": 4 }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 0.01, "layout": "fixed_number", "count": 2 }), "OUT_OF_RANGE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 20000.0, "layout": "fixed_number", "count": 2 }), "OUT_OF_RANGE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_distance", "spacing_m": 0.01 }), "OUT_OF_RANGE"),
            ("revcraft_compute_grid_stations", serde_json::json!({ "span_m": 10.0, "layout": "fixed_number", "count": 4, "extra": 1 }), "UNKNOWN_FIELD"),
            // #119 negative matrix
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 1], "edges": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 99 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 2 }, { "from_element_id": 1, "to_element_id": 2 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 2 }, { "from_element_id": 2, "to_element_id": 1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 2, "flow_l_s": -1.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [{ "from_element_id": 1, "to_element_id": 2, "nested_extra": 1 }] }), "UNKNOWN_FIELD"),
            ("revcraft_analyze_mep_topology", serde_json::json!({ "system_id": 1, "name": "S", "member_ids": [1, 2], "edges": [], "extra": 1 }), "UNKNOWN_FIELD"),
            // #120 negative matrix
            ("revcraft_compute_dimension_chain", serde_json::json!({ "direction": [0.0, 0.0, 0.0], "points_m": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_dimension_chain", serde_json::json!({ "direction": [1.0, 0.0, 0.0], "points_m": [[0.0, 0.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_dimension_chain", serde_json::json!({ "direction": [1.0, 0.0, 0.0], "points_m": [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [1.0, 0.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_dimension_chain", serde_json::json!({ "direction": [1.0, 0.0, 0.0], "points_m": [[0.0, 0.0, 0.0], [0.0, 5.0, 0.0]] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_dimension_chain", serde_json::json!({ "direction": [1.0, 0.0, 0.0], "points_m": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], "extra": 1 }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1650 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase41_daylight_pdm_evm_line_intersect_ifc_qto_e2e() {
        let s = spawn_test_studio().await;

        // 0. Auth-before-parse 401 on all 4 Phase 41 REST routes
        for path in [
            "/api/studio/energy/daylight-factor",
            "/api/studio/schedule4d/pdm-evm",
            "/api/studio/geometry/line-intersect",
            "/api/studio/ifc/quantity-set",
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, None, Some("{}")).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // 1. #121 BRE / CIBSE Split-Flux Average Daylight Factor Calculator
        let df_req = serde_json::json!({
            "rooms": [
                {
                    "room_name": "South Office",
                    "width_m": 6.0,
                    "depth_m": 5.0,
                    "height_m": 3.0,
                    "r_ceiling": 0.80,
                    "r_wall": 0.50,
                    "r_floor": 0.25,
                    "windows": [
                        { "net_area_m2": 6.0, "t_vis": 0.72, "sky_angle_deg": 80.0, "maintenance_factor": 0.85, "reflectance": 0.10 }
                    ]
                },
                {
                    "room_name": "Interior Storage",
                    "width_m": 4.0,
                    "depth_m": 4.0,
                    "height_m": 3.0,
                    "windows": []
                },
                {
                    "room_name": "Corner Studio",
                    "width_m": 6.0,
                    "depth_m": 6.0,
                    "height_m": 3.0,
                    "r_ceiling": 0.99,
                    "r_wall": 0.70,
                    "r_floor": 0.30,
                    "windows": [
                        { "net_area_m2": 4.0, "t_vis": 0.75, "sky_angle_deg": 90.0, "maintenance_factor": 0.90, "reflectance": 0.10 },
                        { "net_area_m2": 3.0, "t_vis": 0.70, "sky_angle_deg": 60.0, "maintenance_factor": 0.85, "reflectance": 0.10 }
                    ]
                }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/energy/daylight-factor", Some(&s.viewer_tok), Some(&df_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let dfj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(dfj["room_count"], 3);
        assert_eq!(dfj["rooms"][0]["passes_cibse_office_2pct"], true);
        assert!(dfj["rooms"][0]["df_avg_pct"].as_f64().unwrap() >= 2.0);
        assert_eq!(dfj["rooms"][1]["passes_cibse_office_2pct"], false);
        assert!((dfj["rooms"][1]["df_avg_pct"].as_f64().unwrap() - 0.0).abs() < 1e-9);
        assert_eq!(dfj["rooms"][2]["passes_cibse_office_2pct"], true);
        assert_eq!(dfj["passing_office_2pct_count"], 2);

        // 2. #122 4D/5D PDM Critical Path & ANSI/EIA-748 EVM Simulator
        let pdm_req = serde_json::json!({
            "project_name": "Tower-Phase41",
            "activities": [
                { "id": "A1", "name": "Excavation", "csi_code": "31-23-00", "duration_days": 10.0, "budget_cost": 100000.0 },
                { "id": "A2", "name": "Foundations", "csi_code": "03-30-00", "duration_days": 15.0, "budget_cost": 200000.0 },
                { "id": "A3", "name": "Site Utilities", "csi_code": "33-10-00", "duration_days": 8.0, "budget_cost": 80000.0 },
                { "id": "M1", "name": "Substantial Completion", "csi_code": "01-77-00", "duration_days": 0.0, "budget_cost": 0.0, "is_milestone": true }
            ],
            "dependencies": [
                { "predecessor": "A1", "successor": "A2", "dep_type": "FS", "lag_days": 0.0 },
                { "predecessor": "A1", "successor": "A3", "dep_type": "SS", "lag_days": 2.0 },
                { "predecessor": "A2", "successor": "M1", "dep_type": "FS", "lag_days": 0.0 },
                { "predecessor": "A3", "successor": "M1", "dep_type": "FS", "lag_days": 0.0 }
            ],
            "data_date": 15.0,
            "progress": [
                { "id": "A1", "actual_pct": 1.0, "actual_cost": 95000.0 },
                { "id": "A2", "actual_pct": 0.4, "actual_cost": 85000.0 },
                { "id": "A3", "actual_pct": 1.0, "actual_cost": 80000.0 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/pdm-evm", Some(&s.viewer_tok), Some(&pdm_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let pj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!((pj["project_duration_days"].as_f64().unwrap() - 25.0).abs() < 1e-6);
        assert!((pj["total_budget_cost"].as_f64().unwrap() - 380000.0).abs() < 1e-6);
        assert_eq!(pj["critical_path_ids"], serde_json::json!(["A1", "A2", "M1"]));
        assert!(pj["evm"]["spi"].as_f64().unwrap() > 1.0);
        assert!(pj["evm"]["cpi"].as_f64().unwrap() > 0.99);

        // 2b. #122 FF/SF dependencies with negative lag_days happy path
        let pdm_ffsf = serde_json::json!({
            "project_name": "FF-SF-Lag",
            "activities": [
                { "id": "A1", "name": "Rough-In", "duration_days": 10.0, "budget_cost": 50000.0 },
                { "id": "A2", "name": "Drywall", "duration_days": 6.0, "budget_cost": 30000.0 },
                { "id": "A3", "name": "Commissioning", "duration_days": 4.0, "budget_cost": 20000.0 }
            ],
            "dependencies": [
                { "predecessor": "A1", "successor": "A2", "dep_type": "FF", "lag_days": -2.0 },
                { "predecessor": "A2", "successor": "A3", "dep_type": "SF", "lag_days": 1.0 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/schedule4d/pdm-evm", Some(&s.viewer_tok), Some(&pdm_ffsf)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let pj2: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pj2["dependency_count"], 2);
        assert!(pj2["evm"].is_null());

        // 3. #123 2D Line-Line & Segment Intersection Calculator (including collinear, endpoint-touch, custom tol)
        let li_req = serde_json::json!({
            "parallel_eps": 1e-8,
            "segment_tol": 1e-6,
            "pairs": [
                { "id": "X-Cross", "a_start": [0.0, 0.0], "a_end": [10.0, 10.0], "b_start": [0.0, 10.0], "b_end": [10.0, 0.0] },
                { "id": "Extension", "a_start": [0.0, 0.0], "a_end": [2.0, 0.0], "b_start": [5.0, -1.0], "b_end": [5.0, 1.0] },
                { "id": "Parallel", "a_start": [0.0, 0.0], "a_end": [10.0, 0.0], "b_start": [0.0, 5.0], "b_end": [10.0, 5.0] },
                { "id": "CollinearOverlap", "a_start": [0.0, 0.0], "a_end": [5.0, 0.0], "b_start": [2.0, 0.0], "b_end": [8.0, 0.0] },
                { "id": "EndpointTouch", "a_start": [0.0, 0.0], "a_end": [4.0, 0.0], "b_start": [4.0, 0.0], "b_end": [4.0, 4.0] }
            ]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/geometry/line-intersect", Some(&s.viewer_tok), Some(&li_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let lj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(lj["pair_count"], 5);
        assert_eq!(lj["intersecting_line_count"], 3);
        assert_eq!(lj["intersecting_segment_count"], 2);
        assert_eq!(lj["parallel_count"], 2);
        assert_eq!(lj["results"][0]["status"], "segment_intersect");
        assert!((lj["results"][0]["point"][0].as_f64().unwrap() - 5.0).abs() < 1e-6);
        assert_eq!(lj["results"][1]["status"], "line_intersect_only");
        assert_eq!(lj["results"][2]["status"], "parallel");
        assert_eq!(lj["results"][3]["status"], "parallel");
        assert_eq!(lj["results"][4]["status"], "segment_intersect");

        // 4. #124 IFC4 / IFC4X3 IfcElementQuantity (Qto_*BaseQuantities) STEP Generator & Validator
        let qto_req = serde_json::json!({
            "ifc_schema": "IFC4X3",
            "doc_guid": "550e8400-e29b-41d4-a716-446655440000",
            "element_id": 1001,
            "element_step_ref": "#42",
            "qto_name": "Qto_WallBaseQuantities",
            "method_of_measurement": "ISO 16739-1",
            "quantities": [
                { "name": "Length", "kind": "length", "value": 6.0 },
                { "name": "GrossSideArea", "kind": "area", "value": 18.0 },
                { "name": "NetVolume", "kind": "volume", "value": 3.6 },
                { "name": "LayerCount", "kind": "count", "value": 3.0 },
                { "name": "ThermalIndex", "kind": "number", "value": 1.25 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/quantity-set", Some(&s.viewer_tok), Some(&qto_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let qj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(qj["quantity_count"], 5);
        assert_eq!(qj["is_standard_qto_prefix"], true);
        let step = qj["step_fragment"].as_str().unwrap();
        assert!(step.contains("IFCQUANTITYLENGTH('Length',$,$,6.000000,$);"));
        assert!(step.contains("IFCQUANTITYAREA('GrossSideArea',$,$,18.000000,$);"));
        assert!(step.contains("IFCQUANTITYVOLUME('NetVolume',$,$,3.600000,$);"));
        assert!(step.contains("IFCQUANTITYCOUNT('LayerCount',$,$,3.000000,$);"));
        assert!(step.contains("IFCQUANTITYNUMBER('ThermalIndex',$,$,1.250000,$);"));
        assert!(step.contains("IFCELEMENTQUANTITY("));
        assert!(step.contains("IFCRELDEFINESBYPROPERTIES("));

        // 4b. #124 IFC4 happy path: weight/time kinds, non-standard qto_name, u32::MAX element_id, STEP escaping (single-quote + non-ASCII BMP & supplementary)
        let qto_ifc4 = serde_json::json!({
            "ifc_schema": "IFC4",
            "doc_guid": "doc-ifc4-esc",
            "element_id": u32::MAX,
            "element_step_ref": "#4294967295",
            "qto_name": "Custom_BeamTakeoff",
            "method_of_measurement": "O'Connor m² 📐",
            "quantities": [
                { "name": "GrossWeight", "kind": "weight", "value": 1250.5, "description": "Steel's mass (kg)" },
                { "name": "InstallTime", "kind": "time", "value": 4.25, "formula": "L*0.5" }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/quantity-set", Some(&s.viewer_tok), Some(&qto_ifc4)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let qj4: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(qj4["is_standard_qto_prefix"], false);
        let step4 = qj4["step_fragment"].as_str().unwrap();
        assert!(step4.contains("IFCQUANTITYWEIGHT('GrossWeight','Steel''s mass (kg)',$,1250.500000,$);"));
        assert!(step4.contains("IFCQUANTITYTIME('InstallTime',$,$,4.250000,'L*0.5');"));
        assert!(step4.contains("'O''Connor m\\X2\\00B2\\X0\\ \\X4\\0001F4D0\\X0\\'"));
        assert!(step4.is_ascii(), "STEP output must be pure ASCII per ISO 10303-21");

        // 5. Authenticated HTTP 400 parity across all 4 REST routes
        for (path, bad_body) in [
            ("/api/studio/energy/daylight-factor", r#"{"rooms":[]}"#),
            ("/api/studio/schedule4d/pdm-evm", r#"{"project_name":"P","activities":[]}"#),
            ("/api/studio/geometry/line-intersect", r#"{"pairs":[]}"#),
            (
                "/api/studio/ifc/quantity-set",
                r##"{"ifc_schema":"IFC4","doc_guid":"d","element_id":1,"element_step_ref":"#1","qto_name":"Qto_WallBaseQuantities","quantities":[{"name":"N","kind":"number","value":1.0}]}"##,
            ),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(bad_body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 on {path}");
        }

        // 6. MCP tools/list discovers all 124 tools including #121-#124
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1700, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        for name in [
            "revcraft_calculate_daylight_factor",
            "revcraft_solve_pdm_evm",
            "revcraft_intersect_lines_2d",
            "revcraft_generate_ifc_quantity_set",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing Phase 41 MCP tool {name}");
        }

        // 7. MCP tools/call happy paths (all 4 tools)
        for (idx, (tool, args)) in [
            (
                "revcraft_calculate_daylight_factor",
                serde_json::json!({ "rooms": [{ "room_name": "Lab", "width_m": 5.0, "depth_m": 4.0, "height_m": 3.0, "windows": [{ "net_area_m2": 4.0 }] }] }),
            ),
            (
                "revcraft_solve_pdm_evm",
                serde_json::json!({ "project_name": "Mini", "activities": [{ "id": "A1", "name": "Work", "duration_days": 5.0, "budget_cost": 1000.0 }] }),
            ),
            (
                "revcraft_intersect_lines_2d",
                serde_json::json!({ "pairs": [{ "id": "P1", "a_start": [0.0, 0.0], "a_end": [2.0, 0.0], "b_start": [1.0, -1.0], "b_end": [1.0, 1.0] }] }),
            ),
            (
                "revcraft_generate_ifc_quantity_set",
                serde_json::json!({
                    "ifc_schema": "IFC4",
                    "doc_guid": "doc-41",
                    "element_id": 7,
                    "element_step_ref": "#100",
                    "qto_name": "Qto_SlabBaseQuantities",
                    "quantities": [{ "name": "GrossArea", "kind": "area", "value": 42.5 }]
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1710 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
            assert!(j["result"]["structuredContent"].is_object());
        }

        // 8. MCP tools/call negative / boundary cases across #121-#124
        for (idx, (tool, args, expected_code)) in [
            // #121
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 0.0, "depth_m": 4.0, "height_m": 3.0, "windows": [] }] }), "OUT_OF_RANGE"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 4.0, "depth_m": 4.0, "height_m": 3.0, "windows": [{ "net_area_m2": 60.0 }] }] }), "OUT_OF_RANGE"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 4.0, "depth_m": 4.0, "height_m": 3.0, "windows": [{ "net_area_m2": 2.0, "sky_angle_deg": 90.1 }] }] }), "OUT_OF_RANGE"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 4.0, "depth_m": 4.0, "height_m": 3.0, "r_wall": 1.0, "windows": [] }] }), "OUT_OF_RANGE"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 4.0, "depth_m": 4.0, "height_m": 3.0, "windows": [{ "net_area_m2": 2.0, "nested_extra": 1 }] }] }), "UNKNOWN_FIELD"),
            ("revcraft_calculate_daylight_factor", serde_json::json!({ "rooms": [{ "room_name": "R", "width_m": 4.0, "depth_m": 4.0, "height_m": 3.0, "windows": [] }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #122
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }, { "id": "A1", "name": "Y", "duration_days": 5.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }, { "id": "A2", "name": "Y", "duration_days": 5.0 }], "dependencies": [{ "predecessor": "A1", "successor": "A2", "dep_type": "FS" }, { "predecessor": "A2", "successor": "A1", "dep_type": "FS" }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "dependencies": [{ "predecessor": "A1", "successor": "A1", "dep_type": "FS" }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "M1", "name": "Mile", "duration_days": 2.0, "is_milestone": true }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "csi_code": "", "duration_days": 5.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "progress": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "progress": [{ "id": "A1", "actual_pct": 0.5, "actual_cost": 10.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "data_date": 2.0, "progress": [{ "id": "A1", "actual_pct": 1.5, "actual_cost": 10.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "data_date": 2.0, "progress": [{ "id": "NOPE", "actual_pct": 0.5, "actual_cost": 10.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pdm_evm", serde_json::json!({ "project_name": "P", "activities": [{ "id": "A1", "name": "X", "duration_days": 5.0 }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #123
            ("revcraft_intersect_lines_2d", serde_json::json!({ "pairs": [{ "id": "Zero", "a_start": [0.0, 0.0], "a_end": [0.0, 0.0], "b_start": [0.0, 0.0], "b_end": [1.0, 0.0] }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_intersect_lines_2d", serde_json::json!({ "pairs": [{ "id": "P", "a_start": [0.0, 0.0], "a_end": [1.0, 0.0], "b_start": [0.0, 1.0], "b_end": [1.0, 1.0], "nested_extra": 1 }] }), "UNKNOWN_FIELD"),
            ("revcraft_intersect_lines_2d", serde_json::json!({ "pairs": [{ "id": "P", "a_start": [0.0, 0.0], "a_end": [1.0, 0.0], "b_start": [0.0, 1.0], "b_end": [1.0, 1.0] }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #124
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Idx", "kind": "number", "value": 1.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 0, "element_step_ref": "#10", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#1000", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#5000000000", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": -1.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }, { "name": "Length", "kind": "length", "value": 2.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "bad-ref", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_quantity_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "qto_name": "Qto_WallBaseQuantities", "quantities": [{ "name": "Length", "kind": "length", "value": 1.0 }], "extra": 1 }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1750 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
        }
    }

    #[tokio::test]
    async fn phase42_w_shape_duct_tree_pipe_network_ifc_pset_e2e() {
        let s = spawn_test_studio().await;

        // 0. Auth-before-parse 401 on all 4 Phase 42 REST routes
        for path in [
            "/api/studio/structural/w-shape-section",
            "/api/studio/mep/duct-tree",
            "/api/studio/mep/pipe-network",
            "/api/studio/ifc/property-set",
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, None, Some("{}")).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
        }

        // 1. #125 W-Shape Steel Section Properties (AISC W14x90 & W18x50)
        let w_req = serde_json::json!({
            "sections": [
                { "name": "W14x90", "depth_d_m": 0.356, "flange_width_bf_m": 0.368, "flange_thickness_tf_m": 0.018, "web_thickness_tw_m": 0.0112 },
                { "name": "W18x50", "depth_d_m": 0.457, "flange_width_bf_m": 0.190, "flange_thickness_tf_m": 0.0145, "web_thickness_tw_m": 0.0090 }
            ]
        })
        .to_string();
        let (st, _, body) =
            http_call(s.addr, Method::POST, "/api/studio/structural/w-shape-section", Some(&s.viewer_tok), Some(&w_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let wj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(wj["section_count"], 2);
        assert!(wj["sections"][0]["area_m2"].as_f64().unwrap() > 0.016);
        assert!(wj["sections"][0]["zx_m3"].as_f64().unwrap() > wj["sections"][0]["sx_m3"].as_f64().unwrap());
        assert!(wj["sections"][1]["mass_kg_per_m"].as_f64().unwrap() > 65.0);

        // 2. #126 ASHRAE Equal-Friction Duct Tree Sizer
        let duct_req = serde_json::json!({
            "target_friction_pa_m": 0.8,
            "terminal_static_pa": 25.0,
            "segments": [
                { "id": "M1", "is_main": true, "airflow_m3_s": 1.2, "length_m": 15.0, "sum_c": 0.6, "aspect_ratio": 1.5 },
                { "id": "B1", "parent": "M1", "is_main": false, "airflow_m3_s": 0.7, "length_m": 10.0, "sum_c": 1.2, "aspect_ratio": 1.5 },
                { "id": "B2", "parent": "M1", "is_main": false, "airflow_m3_s": 0.5, "length_m": 8.0, "sum_c": 1.0, "aspect_ratio": 1.5 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/duct-tree", Some(&s.viewer_tok), Some(&duct_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let dj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(dj["segment_count"], 3);
        assert!(dj["fan_static_pressure_pa"].as_f64().unwrap() > 25.0);
        assert!(!dj["critical_index_run"].as_array().unwrap().is_empty());

        // 3. #127 Looped Hydronic Pipe & Pump Network GGA Solver
        let pipe_req = serde_json::json!({
            "nodes": [
                { "id": "R1", "kind": "reservoir", "fixed_head_m": 50.0 },
                { "id": "J1", "kind": "junction", "demand_m3_s": 0.015, "elevation_m": 10.0 },
                { "id": "J2", "kind": "junction", "demand_m3_s": 0.010, "elevation_m": 12.0 }
            ],
            "links": [
                { "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 120.0, "diameter_m": 0.15, "roughness_m": 0.00015, "minor_loss_k": 1.0 },
                { "id": "P2", "from": "J1", "to": "J2", "kind": "pipe", "length_m": 80.0, "diameter_m": 0.10, "roughness_m": 0.00015, "minor_loss_k": 0.5 },
                { "id": "P3", "from": "R1", "to": "J2", "kind": "pipe", "length_m": 150.0, "diameter_m": 0.125, "roughness_m": 0.00015, "minor_loss_k": 0.5 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/pipe-network", Some(&s.viewer_tok), Some(&pipe_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let pj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pj["converged"], true);
        assert_eq!(pj["node_count"], 3);
        assert_eq!(pj["link_count"], 3);

        // 3b. #127 Mixed Pump + Pipe network happy path
        let pump_req = serde_json::json!({
            "nodes": [
                { "id": "R1", "kind": "reservoir", "fixed_head_m": 10.0 },
                { "id": "J1", "kind": "junction", "demand_m3_s": 0.0, "elevation_m": 10.0 },
                { "id": "J2", "kind": "junction", "demand_m3_s": 0.02, "elevation_m": 25.0 }
            ],
            "links": [
                { "id": "PUMP1", "from": "R1", "to": "J1", "kind": "pump", "shutoff_head_m": 45.0, "resistance_r": 2500.0, "exponent_n": 2.0, "speed_ratio": 1.0 },
                { "id": "PIPE1", "from": "J1", "to": "J2", "kind": "pipe", "length_m": 100.0, "diameter_m": 0.15, "roughness_m": 0.00015, "minor_loss_k": 1.0 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mep/pipe-network", Some(&s.viewer_tok), Some(&pump_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let ppj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(ppj["converged"], true);
        assert_eq!(ppj["link_count"], 2);

        // 4. #128 IFC4 / IFC4X3 IfcPropertySet (Pset_*Common) STEP Generator & Validator
        let pset_req = serde_json::json!({
            "ifc_schema": "IFC4",
            "doc_guid": "550e8400-e29b-41d4-a716-446655440000",
            "element_id": 2001,
            "element_step_ref": "#42",
            "pset_name": "Pset_WallCommon",
            "description": "Exterior wall's thermal & fire metadata (W/m²K)",
            "properties": [
                { "name": "Reference", "value_type": "identifier", "string_value": "EW-01" },
                { "name": "IsExternal", "value_type": "boolean", "bool_value": true },
                { "name": "LoadBearing", "value_type": "boolean", "bool_value": false },
                { "name": "FireRating", "value_type": "label", "string_value": "2HR" },
                { "name": "ThermalTransmittance", "value_type": "thermal_transmittance", "number_value": 0.24 },
                { "name": "LayerCount", "value_type": "integer", "integer_value": 5 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/property-set", Some(&s.viewer_tok), Some(&pset_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let psj: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(psj["property_count"], 6);
        assert_eq!(psj["is_standard_pset_prefix"], true);
        let step = psj["step_fragment"].as_str().unwrap();
        assert!(step.contains("IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('EW-01'),$);"));
        assert!(step.contains("IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);"));
        assert!(step.contains("IFCPROPERTYSINGLEVALUE('LoadBearing',$,IFCBOOLEAN(.F.),$);"));
        assert!(step.contains("IFCPROPERTYSINGLEVALUE('ThermalTransmittance',$,IFCTHERMALTRANSMITTANCEMEASURE(0.240000),$);"));
        assert!(step.contains("IFCPROPERTYSINGLEVALUE('LayerCount',$,IFCINTEGER(5),$);"));
        assert!(step.contains("IFCPROPERTYSET("));
        assert!(step.contains("IFCRELDEFINESBYPROPERTIES("));
        assert!(step.contains("wall''s thermal & fire metadata (W/m\\X2\\00B2\\X0\\K)"));
        assert!(step.is_ascii());

        // 4b. #128 IFC4X3 happy path: real (negative), text, area, volume, non-standard pset prefix, quote in name, supplementary Unicode (>U+FFFF)
        let pset_ext_req = serde_json::json!({
            "ifc_schema": "IFC4X3",
            "doc_guid": "doc-ext-42",
            "element_id": 4_294_967_295_u64,
            "element_step_ref": "#4294967295",
            "pset_name": "Custom_Wall's_Props",
            "properties": [
                { "name": "TempOffset", "value_type": "real", "number_value": -12.5 },
                { "name": "Note's", "value_type": "text", "string_value": "Tower \u{1F3D7}" },
                { "name": "NetArea", "value_type": "area", "number_value": 18.75 },
                { "name": "GrossVol", "value_type": "volume", "number_value": 4.25 }
            ]
        })
        .to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/ifc/property-set", Some(&s.viewer_tok), Some(&pset_ext_req)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let psej: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(psej["is_standard_pset_prefix"], false);
        assert_eq!(psej["property_count"], 4);
        let step_ext = psej["step_fragment"].as_str().unwrap();
        assert!(step_ext.contains("IFCREAL(-12.500000)"));
        assert!(step_ext.contains("IFCTEXT('Tower \\X4\\0001F3D7\\X0\\')"));
        assert!(step_ext.contains("IFCAREAMEASURE(18.750000)"));
        assert!(step_ext.contains("IFCVOLUMEMEASURE(4.250000)"));
        assert!(step_ext.contains("'Custom_Wall''s_Props'"));
        assert!(step_ext.contains("'Note''s'"));
        assert!(step_ext.is_ascii());

        // 5. Authenticated HTTP 400 parity across all 4 REST routes
        for (path, bad_body) in [
            ("/api/studio/structural/w-shape-section", r#"{"sections":[]}"#),
            ("/api/studio/mep/duct-tree", r#"{"segments":[]}"#),
            ("/api/studio/mep/pipe-network", r#"{"nodes":[],"links":[]}"#),
            (
                "/api/studio/ifc/property-set",
                r##"{"ifc_schema":"IFC4","doc_guid":"d","element_id":1,"element_step_ref":"#1000","pset_name":"Pset_WallCommon","properties":[{"name":"A","value_type":"boolean","bool_value":true}]}"##,
            ),
        ] {
            let (st, _, _) = http_call(s.addr, Method::POST, path, Some(&s.viewer_tok), Some(bad_body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 on {path}");
        }

        // 6. MCP tools/list discovers all 128 tools including #125-#128
        let list_rpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1800, "method": "tools/list", "params": {} }).to_string();
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&list_rpc)).await;
        assert_eq!(st, StatusCode::OK);
        let list_j: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tools = list_j["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 128);
        for name in [
            "revcraft_compute_w_shape_section",
            "revcraft_size_ashrae_duct_tree",
            "revcraft_solve_pipe_network",
            "revcraft_generate_ifc_property_set",
        ] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing Phase 42 MCP tool {name}");
        }

        // 7. MCP tools/call happy paths (all 4 tools)
        for (idx, (tool, args)) in [
            (
                "revcraft_compute_w_shape_section",
                serde_json::json!({ "sections": [{ "name": "W14x90", "depth_d_m": 0.356, "flange_width_bf_m": 0.368, "flange_thickness_tf_m": 0.018, "web_thickness_tw_m": 0.0112 }] }),
            ),
            (
                "revcraft_size_ashrae_duct_tree",
                serde_json::json!({ "segments": [{ "id": "M1", "is_main": true, "airflow_m3_s": 0.8, "length_m": 10.0 }] }),
            ),
            (
                "revcraft_solve_pipe_network",
                serde_json::json!({
                    "nodes": [
                        { "id": "R1", "kind": "reservoir", "fixed_head_m": 40.0 },
                        { "id": "J1", "kind": "junction", "demand_m3_s": 0.01, "elevation_m": 5.0 }
                    ],
                    "links": [
                        { "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 50.0, "diameter_m": 0.1 }
                    ]
                }),
            ),
            (
                "revcraft_generate_ifc_property_set",
                serde_json::json!({
                    "ifc_schema": "IFC4X3",
                    "doc_guid": "doc-42",
                    "element_id": 12,
                    "element_step_ref": "#55",
                    "pset_name": "Pset_BeamCommon",
                    "properties": [{ "name": "Span", "value_type": "length", "number_value": 6.5 }]
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1810 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], false, "MCP {tool} failed: {j}");
            assert!(j["result"]["structuredContent"].is_object());
        }

        // 8. MCP tools/call negative / boundary matrix across #125-#128
        for (idx, (tool, args, expected_code)) in [
            // #125
            ("revcraft_compute_w_shape_section", serde_json::json!({ "sections": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_w_shape_section", serde_json::json!({ "sections": [{ "name": "Bad", "depth_d_m": 0.02, "flange_width_bf_m": 0.2, "flange_thickness_tf_m": 0.015, "web_thickness_tw_m": 0.01 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_w_shape_section", serde_json::json!({ "sections": [{ "name": "Bad", "depth_d_m": 0.3, "flange_width_bf_m": 0.01, "flange_thickness_tf_m": 0.015, "web_thickness_tw_m": 0.02 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_compute_w_shape_section", serde_json::json!({ "sections": [{ "name": "Ok", "depth_d_m": 0.3, "flange_width_bf_m": 0.2, "flange_thickness_tf_m": 0.015, "web_thickness_tw_m": 0.01 }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #126
            ("revcraft_size_ashrae_duct_tree", serde_json::json!({ "segments": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_size_ashrae_duct_tree", serde_json::json!({ "segments": [{ "id": "M1", "is_main": true, "airflow_m3_s": 0.0, "length_m": 5.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_size_ashrae_duct_tree", serde_json::json!({ "segments": [{ "id": "M1", "parent": "NOPE", "is_main": true, "airflow_m3_s": 0.5, "length_m": 5.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_size_ashrae_duct_tree", serde_json::json!({ "segments": [{ "id": "M1", "is_main": true, "airflow_m3_s": 0.5, "length_m": 5.0 }], "extra": 1 }), "UNKNOWN_FIELD"),
            // #127
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "J1", "kind": "junction", "demand_m3_s": 0.01, "elevation_m": 0.0 }], "links": [] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction", "demand_m3_s": 0.01, "elevation_m": 0.0 }], "links": [{ "id": "P1", "from": "R1", "to": "R1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0, "demand_m3_s": 0.01 }], "links": [{ "id": "P1", "from": "R1", "to": "R1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir" }], "links": [{ "id": "P1", "from": "R1", "to": "R1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "J1", "kind": "junction", "fixed_head_m": 20.0 }], "links": [{ "id": "P1", "from": "J1", "to": "J1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction" }], "links": [{ "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1, "shutoff_head_m": 20.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction" }], "links": [{ "id": "U1", "from": "R1", "to": "J1", "kind": "pump", "shutoff_head_m": 20.0, "resistance_r": 100.0, "length_m": 10.0 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "R1", "kind": "junction" }], "links": [{ "id": "P1", "from": "R1", "to": "R1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction" }], "links": [{ "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }, { "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction" }], "links": [{ "id": "P1", "from": "R1", "to": "MISSING", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.1 }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }, { "id": "J1", "kind": "junction" }], "links": [{ "id": "P1", "from": "R1", "to": "J1", "kind": "pipe", "length_m": 10.0, "diameter_m": 0.05, "roughness_m": 0.01 }] }), "OUT_OF_RANGE"),
            ("revcraft_solve_pipe_network", serde_json::json!({ "nodes": [{ "id": "R1", "kind": "reservoir", "fixed_head_m": 30.0 }], "links": [], "extra": 1 }), "UNKNOWN_FIELD"),
            // #128
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 0, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#4294967296", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#0", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#01", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "L", "value_type": "length", "number_value": -1.0 }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "U", "value_type": "thermal_transmittance", "number_value": -0.1 }] }), "OUT_OF_RANGE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "string_value": "yes" }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true, "string_value": "extra" }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }, { "name": "A", "value_type": "boolean", "bool_value": false }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "EVIL_REFLECT_SCHEMA", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }] }), "INVALID_PARAM_VALUE"),
            ("revcraft_generate_ifc_property_set", serde_json::json!({ "ifc_schema": "IFC4", "doc_guid": "d", "element_id": 1, "element_step_ref": "#10", "pset_name": "Pset_WallCommon", "properties": [{ "name": "A", "value_type": "boolean", "bool_value": true }], "extra": 1 }), "UNKNOWN_FIELD"),
        ]
        .into_iter()
        .enumerate()
        {
            let rpc = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1850 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string();
            let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/mcp", Some(&s.viewer_tok), Some(&rpc)).await;
            assert_eq!(st, StatusCode::OK);
            let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(j["result"]["isError"], true, "MCP {tool} expected error: {j}");
            assert_eq!(j["result"]["structuredContent"]["error"]["code"], expected_code, "MCP {tool} wrong code: {j}");
            assert!(
                !j["result"]["structuredContent"]["error"]["message"].as_str().unwrap_or("").contains("EVIL_REFLECT_SCHEMA"),
                "error message must not reflect raw invalid enum value"
            );
        }
    }
}
