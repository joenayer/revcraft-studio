#![forbid(unsafe_code)]
//! RevCraft Studio Unified Engineering & Analytical Engine (`revcraft-engineering`).
//!
//! Consolidates the pure-Rust engineering solvers mined from `joenayer/revcraft`
//! (`v0.8.0`) directly into private `joenayer/revcraft-studio` and bridges them
//! natively to `revcraft-rvt-writer` (`RvtWriter`):
//!
//! - [`geom`]: Pure-Rust `f64` geometry kernel (wall joins, curved arcs, curtain walls,
//!   multi-story stairs, ISO 128 HLR, OBB/SAT, W-shapes, rebar cages).
//! - [`bim`]: Parametric BIM domain model, Eurocode 2 / ACI 318 structural design checks,
//!   BS 8666 Bar Bending Schedules, ISO 13790 / NYCECC 2020 BEM & BRE Daylight,
//!   Todini–Pilati GGA pipe hydraulics & ASHRAE Ch. 21 equal-friction HVAC duct sizing,
//!   4D/5D CPM + EVM, and formula solver.
//! - [`saf`] & [`saf_xlsx`]: Structural Analysis Format (SAF v2.1.0) extraction & OOXML `.xlsx`.
//! - [`fea`]: 3D direct-stiffness frame + flat-shell (CST + Batoz DKT) FEA, P-Delta geometric
//!   stiffness, modal seismic analysis, and RCM + Bathe COLSOL skyline `LDL^T` solver.
//! - [`pointcloud`]: ASPRS LAS 1.2/1.4 & ASCII XYZ/PTS parsing, deterministic voxel
//!   downsampling, RANSAC + 3x3 Jacobi PCA plane refit, and USIBD LOA 10–50 deviation audit.
//! - [`bridge`]: Clean-room `RvtWriter` -> `BimModel` converter & unified one-call engineering suite.

pub mod bim;
pub mod bridge;
pub mod constraints;
pub mod fea;
pub mod geom;
pub mod pointcloud;
pub mod saf;
pub mod saf_xlsx;
pub mod sheet_pdf;
pub mod sheet_svg;

pub use bridge::{
    EngineeringSuiteOptions, StudioEngineeringSuiteReport, run_engineering_suite_on_model, run_studio_engineering_suite,
    rvt_writer_to_bim_model, rvt_writer_to_bim_model_with_options,
};
pub use constraints::{
    ConstraintAxis, ConstraintConflict, ConstraintElement, ConstraintError, ConstraintFace, ConstraintSolveOptions, ConstraintSolveReport,
    ElementConstraintDelta, ParametricConstraint, solve_parametric_constraints,
};
pub use sheet_pdf::{SheetSize, ViewPreset, export_hlr_section_pdf, export_sheet_pdf};
pub use sheet_svg::{draw_floor_plan_svg, draw_hlr_custom_section_svg, draw_hlr_section_svg};
