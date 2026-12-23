//! Phase 4 Cloud Worksharing: Borrowing Requests & Relinquish-All-Mine, Incremental Delta
//! Sync Packets, BCF-Compatible Clash Detection & Coordination Issues, Model Version History /
//! Forward Rollback, and Design Collaboration Packages.
//!
//! All state transitions live here and are invoked via `CentralHub` (and delegated inside
//! `SqliteWorkshareStore`'s `BEGIN IMMEDIATE` transactions) so RBAC, lock invariants, and
//! SHA-256 integrity checks have a single source of truth.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    CentralHub, DeltaOp, ElementRecord, HostedProject, RevisionEntry, Role, SyncOutcome, WorksetLease, WorkshareError,
    compute_elements_sha256,
};

pub const MAX_BORROW_LEASE_TTL_S: u64 = 86_400;
pub const MAX_TEXT_FIELD_LEN: usize = 2_000;
pub const MAX_CLASH_TOLERANCE_M: f64 = 10.0;
pub const MAX_CLASH_ELEMENTS: usize = 2_000;
pub const MAX_CLASH_FINDINGS: usize = 500;
pub const MAX_ISSUE_ELEMENTS: usize = 500;

pub(crate) fn check_clean_text(field: &str, raw: &str, max_len: usize, allow_empty: bool) -> Result<String, WorkshareError> {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(WorkshareError::InvalidInput(format!("{field} cannot be empty")));
    }
    if trimmed.len() > max_len {
        return Err(WorkshareError::InvalidInput(format!("{field} exceeds max length {max_len}")));
    }
    if trimmed.bytes().any(|b| (b < 0x20 && b != b'\n' && b != b'\t') || b == 0x7f) {
        return Err(WorkshareError::InvalidInput(format!("{field} contains disallowed control characters")));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn check_clean_single_line(field: &str, raw: &str, max_len: usize) -> Result<String, WorkshareError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorkshareError::InvalidInput(format!("{field} cannot be empty")));
    }
    if trimmed.len() > max_len {
        return Err(WorkshareError::InvalidInput(format!("{field} exceeds max length {max_len}")));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(WorkshareError::InvalidInput(format!("{field} contains disallowed control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_iso_date(raw: &str) -> Result<String, WorkshareError> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(WorkshareError::InvalidInput(format!("due_date `{s}` must be YYYY-MM-DD")));
    }
    if !bytes.iter().enumerate().all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit()) {
        return Err(WorkshareError::InvalidInput(format!("due_date `{s}` must be YYYY-MM-DD")));
    }
    let year: u32 = s[0..4].parse().map_err(|_| WorkshareError::InvalidInput("invalid year".to_string()))?;
    let month: u32 = s[5..7].parse().map_err(|_| WorkshareError::InvalidInput("invalid month".to_string()))?;
    let day: u32 = s[8..10].parse().map_err(|_| WorkshareError::InvalidInput("invalid day".to_string()))?;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) {
                29
            } else {
                28
            }
        }
        _ => return Err(WorkshareError::InvalidInput(format!("due_date `{s}` has invalid month"))),
    };
    if year < 1970 || day == 0 || day > max_day {
        return Err(WorkshareError::InvalidInput(format!("due_date `{s}` is out of calendar range")));
    }
    Ok(s.to_string())
}

pub(crate) fn next_id(project: &mut HostedProject, prefix: &str) -> String {
    project.next_seq = project.next_seq.saturating_add(1);
    format!("{prefix}-{:04}", project.next_seq)
}

// ============================================================================
// 1. Workset Borrowing Requests & Relinquish All Mine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorrowRequestStatus {
    Pending,
    Granted,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorrowRequest {
    pub id: String,
    pub workset: String,
    pub requester: String,
    pub owner_at_request: String,
    pub requested_lease_ttl_s: u64,
    pub message: String,
    pub status: BorrowRequestStatus,
    pub created_at_s: u64,
    pub resolved_at_s: Option<u64>,
    pub resolved_by: Option<String>,
    pub resolution_note: Option<String>,
}

// ============================================================================
// 2. Incremental Delta Sync Packets
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaSyncPacket {
    pub project_id: String,
    pub from_revision: u64,
    pub to_revision: u64,
    pub model_sha256: String,
    pub revisions: Vec<RevisionEntry>,
    pub compacted_ops: Vec<DeltaOp>,
    pub changed_worksets: Vec<String>,
}

// ============================================================================
// 3. BCF-Compatible Coordination Issues & Automated 3D AABB Clash Detection
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    Clash,
    Design,
    Constructability,
    Rfi,
    Safety,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssuePriority {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    Open,
    InProgress,
    Resolved,
    Closed,
}

impl IssueStatus {
    pub fn can_transition_to(self, target: Self) -> bool {
        if self == target {
            return true;
        }
        match self {
            Self::Open => matches!(target, Self::InProgress | Self::Resolved | Self::Closed),
            Self::InProgress => matches!(target, Self::Open | Self::Resolved | Self::Closed),
            Self::Resolved => matches!(target, Self::Open | Self::Closed),
            Self::Closed => matches!(target, Self::Open),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueViewpoint {
    pub camera_position_m: [f64; 3],
    pub camera_target_m: [f64; 3],
    pub camera_up: [f64; 3],
    pub section_box_min_m: Option<[f64; 3]>,
    pub section_box_max_m: Option<[f64; 3]>,
}

impl IssueViewpoint {
    pub fn validate(&self) -> Result<(), WorkshareError> {
        let all_finite = |v: [f64; 3]| v.iter().all(|c| c.is_finite());
        if !all_finite(self.camera_position_m) || !all_finite(self.camera_target_m) || !all_finite(self.camera_up) {
            return Err(WorkshareError::InvalidInput("viewpoint camera coordinates must be finite".to_string()));
        }
        let dx = self.camera_target_m[0] - self.camera_position_m[0];
        let dy = self.camera_target_m[1] - self.camera_position_m[1];
        let dz = self.camera_target_m[2] - self.camera_position_m[2];
        let dist2 = dx * dx + dy * dy + dz * dz;
        if !dist2.is_finite() || dist2 <= 1e-12 {
            return Err(WorkshareError::InvalidInput("viewpoint camera_position_m and camera_target_m must be distinct".to_string()));
        }
        let up2 = self.camera_up[0] * self.camera_up[0] + self.camera_up[1] * self.camera_up[1] + self.camera_up[2] * self.camera_up[2];
        if !up2.is_finite() || up2 <= 1e-12 {
            return Err(WorkshareError::InvalidInput("viewpoint camera_up must be non-zero".to_string()));
        }
        match (self.section_box_min_m, self.section_box_max_m) {
            (Some(bmin), Some(bmax)) => {
                if !all_finite(bmin) || !all_finite(bmax) {
                    return Err(WorkshareError::InvalidInput("viewpoint section_box bounds must be finite".to_string()));
                }
                for i in 0..3 {
                    if bmin[i] >= bmax[i] {
                        return Err(WorkshareError::InvalidInput(
                            "viewpoint section_box_min_m must be strictly less than section_box_max_m".to_string(),
                        ));
                    }
                }
            }
            (None, None) => {}
            _ => {
                return Err(WorkshareError::InvalidInput(
                    "viewpoint section_box_min_m and section_box_max_m must both be set or both omitted".to_string(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub id: String,
    pub author: String,
    pub body: String,
    pub created_at_s: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoordinationIssue {
    pub id: String,
    pub title: String,
    pub description: String,
    pub kind: IssueKind,
    pub priority: IssuePriority,
    pub status: IssueStatus,
    pub created_by: String,
    pub created_at_s: u64,
    pub updated_at_s: u64,
    pub assignee: Option<String>,
    pub due_date: Option<String>,
    pub element_ids: Vec<String>,
    pub viewpoint: Option<IssueViewpoint>,
    pub clash_fingerprint: Option<String>,
    pub comments: Vec<IssueComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIssueInput {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub kind: IssueKind,
    pub priority: IssuePriority,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub element_ids: Vec<String>,
    #[serde(default)]
    pub viewpoint: Option<IssueViewpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionIssueInput {
    pub status: IssueStatus,
    #[serde(default)]
    pub assignee: Option<Option<String>>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClashCheckInput {
    #[serde(default)]
    pub workset_a: Option<String>,
    #[serde(default)]
    pub workset_b: Option<String>,
    #[serde(default)]
    pub tolerance_m: f64,
    #[serde(default)]
    pub auto_create_issues: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharePackageInput {
    pub name: String,
    pub snapshot_tag: String,
    pub worksets: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClashFinding {
    pub element_a: String,
    pub workset_a: String,
    pub element_b: String,
    pub workset_b: String,
    pub overlap_min_m: [f64; 3],
    pub overlap_max_m: [f64; 3],
    pub overlap_volume_m3: f64,
    pub centroid_m: [f64; 3],
    pub fingerprint: String,
    pub issue_id: Option<String>,
}

pub(crate) fn extract_aabb(props: &BTreeMap<String, Value>) -> Option<([f64; 3], [f64; 3])> {
    let parse_vec3 = |v: &Value| -> Option<[f64; 3]> {
        let arr = v.as_array()?;
        if arr.len() != 3 {
            return None;
        }
        let x = arr[0].as_f64()?;
        let y = arr[1].as_f64()?;
        let z = arr[2].as_f64()?;
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return None;
        }
        Some([x, y, z])
    };
    let bmin = parse_vec3(props.get("bbox_min")?)?;
    let bmax = parse_vec3(props.get("bbox_max")?)?;
    if (0..3).any(|i| bmin[i] > bmax[i]) {
        return None;
    }
    Some((bmin, bmax))
}

// ============================================================================
// 4. Design Collaboration Packages (BIM Collaborate Pro Shared/Consumed Swimlanes)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageConsumption {
    pub consumer: String,
    pub consumed_at_s: u64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignPackage {
    pub id: String,
    pub name: String,
    pub snapshot_tag: String,
    pub snapshot_revision: u64,
    pub snapshot_sha256: String,
    pub worksets: Vec<String>,
    pub shared_by: String,
    pub shared_at_s: u64,
    pub notes: String,
    pub consumptions: Vec<PackageConsumption>,
}

// ============================================================================
// CentralHub Phase 4 Implementations
// ============================================================================

impl CentralHub {
    /// Submits a borrowing request for a workset currently leased by another user.
    pub fn request_workset_borrow(
        &mut self,
        project_id: &str,
        actor: &str,
        workset: &str,
        requested_lease_ttl_s: u64,
        message: impl Into<String>,
        now_s: u64,
    ) -> Result<BorrowRequest, WorkshareError> {
        if requested_lease_ttl_s == 0 || requested_lease_ttl_s > MAX_BORROW_LEASE_TTL_S {
            return Err(WorkshareError::InvalidInput(format!("requested_lease_ttl_s must be in 1..={MAX_BORROW_LEASE_TTL_S}")));
        }
        let clean_msg = check_clean_text("message", &message.into(), 500, true)?;
        let prev = self.projects.get(project_id).cloned();
        let req = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "request workset borrow")?;
            if !proj.worksets.contains_key(workset) {
                return Err(WorkshareError::WorksetNotFound(workset.to_string()));
            }
            let owner = match proj.active_lease(workset, now_s) {
                Some(lease) if lease.owner == actor => {
                    return Err(WorkshareError::InvalidInput(format!("workset `{workset}` is already borrowed by `{actor}`")));
                }
                Some(lease) => lease.owner.clone(),
                None => {
                    return Err(WorkshareError::InvalidInput(format!("workset `{workset}` has no active lease; borrow it directly")));
                }
            };
            // Auto-cancel stale pending requests on this workset whose original holder changed.
            for req in proj.borrow_requests.values_mut() {
                if req.status == BorrowRequestStatus::Pending && req.workset == workset && req.owner_at_request != owner {
                    req.status = BorrowRequestStatus::Cancelled;
                    req.resolved_at_s = Some(now_s);
                    req.resolved_by = Some("system".to_string());
                    req.resolution_note = Some("Superseded: workset lease holder changed".to_string());
                }
            }
            let duplicate = proj
                .borrow_requests
                .values()
                .any(|r| r.status == BorrowRequestStatus::Pending && r.workset == workset && r.requester == actor);
            if duplicate {
                return Err(WorkshareError::Conflict(format!(
                    "pending borrow request already exists for `{actor}` on workset `{workset}`"
                )));
            }
            let id = next_id(proj, "BR");
            let req = BorrowRequest {
                id: id.clone(),
                workset: workset.to_string(),
                requester: actor.to_string(),
                owner_at_request: owner,
                requested_lease_ttl_s,
                message: clean_msg,
                status: BorrowRequestStatus::Pending,
                created_at_s: now_s,
                resolved_at_s: None,
                resolved_by: None,
                resolution_note: None,
            };
            proj.borrow_requests.insert(id, req.clone());
            req
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(req)
    }

    /// Resolves a pending borrow request:
    /// - `grant == true`: current active lease owner or `Admin` atomically transfers the workset lease to the requester.
    /// - `grant == false`: requester cancels (`Cancelled`), or current owner / `Admin` denies (`Denied`).
    pub fn resolve_borrow_request(
        &mut self,
        project_id: &str,
        actor: &str,
        request_id: &str,
        grant: bool,
        note: Option<String>,
        now_s: u64,
    ) -> Result<(BorrowRequest, Option<WorksetLease>), WorkshareError> {
        let clean_note = match note {
            Some(n) => Some(check_clean_text("note", &n, 500, true)?),
            None => None,
        };
        let prev = self.projects.get(project_id).cloned();
        let outcome = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let existing = proj
                .borrow_requests
                .get(request_id)
                .cloned()
                .ok_or_else(|| WorkshareError::NotFound(format!("borrow request `{request_id}` not found")))?;
            let is_requester = existing.requester == actor;
            // Allow a (possibly demoted) requester to self-cancel their own pending request;
            // all other resolutions require at least Editor privileges.
            let actor_role = if !grant && is_requester {
                proj.require_role(actor, |_| true, "cancel own borrow request")?
            } else {
                proj.require_role(actor, Role::can_edit, "resolve borrow request")?
            };
            if existing.status != BorrowRequestStatus::Pending {
                return Err(WorkshareError::Conflict(format!("borrow request `{request_id}` is already {:?}", existing.status)));
            }
            let current_owner = proj.active_lease(&existing.workset, now_s).map(|l| l.owner.clone());
            let is_owner = current_owner.as_deref() == Some(actor);
            let is_admin = actor_role.can_admin();

            if grant {
                if !is_owner && !is_admin {
                    return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "grant borrow request" });
                }
                if current_owner.is_none() {
                    return Err(WorkshareError::Conflict(format!(
                        "workset `{}` has no active lease to transfer; requester can borrow it directly",
                        existing.workset
                    )));
                }
                // Re-verify requester still holds edit permission (prevents stale privilege escalation).
                proj.require_role(&existing.requester, Role::can_edit, "receive workset borrow lease")?;
                let lease = WorksetLease {
                    owner: existing.requester.clone(),
                    acquired_at_s: now_s,
                    expires_at_s: now_s.saturating_add(existing.requested_lease_ttl_s),
                };
                let ws =
                    proj.worksets.get_mut(&existing.workset).ok_or_else(|| WorkshareError::WorksetNotFound(existing.workset.clone()))?;
                ws.lease = Some(lease.clone());

                for (rid, other) in &mut proj.borrow_requests {
                    if rid != request_id && other.status == BorrowRequestStatus::Pending && other.workset == existing.workset {
                        other.status = BorrowRequestStatus::Cancelled;
                        other.resolved_at_s = Some(now_s);
                        other.resolved_by = Some("system".to_string());
                        other.resolution_note = Some(format!("Superseded by granted borrow request {request_id}"));
                    }
                }

                let req = proj.borrow_requests.get_mut(request_id).expect("verified exists");
                req.status = BorrowRequestStatus::Granted;
                req.resolved_at_s = Some(now_s);
                req.resolved_by = Some(actor.to_string());
                req.resolution_note = clean_note;
                (req.clone(), Some(lease))
            } else {
                if !is_owner && !is_admin && !is_requester {
                    return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "deny borrow request" });
                }
                let req = proj.borrow_requests.get_mut(request_id).expect("verified exists");
                req.status =
                    if is_requester && !is_owner && !is_admin { BorrowRequestStatus::Cancelled } else { BorrowRequestStatus::Denied };
                req.resolved_at_s = Some(now_s);
                req.resolved_by = Some(actor.to_string());
                req.resolution_note = clean_note;
                (req.clone(), None)
            }
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(outcome)
    }

    /// Lists borrow requests for a project (optionally filtered to `Pending`).
    pub fn list_borrow_requests(&self, project_id: &str, actor: &str, pending_only: bool) -> Result<Vec<BorrowRequest>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list borrow requests")?;
        Ok(proj.borrow_requests.values().filter(|r| !pending_only || r.status == BorrowRequestStatus::Pending).cloned().collect())
    }

    /// Releases every workset lease currently held by `actor` in one atomic operation ("Relinquish All Mine").
    pub fn relinquish_all_mine(&mut self, project_id: &str, actor: &str) -> Result<Vec<String>, WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        let released = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "relinquish own worksets")?;
            let mut names = Vec::new();
            for (name, ws) in &mut proj.worksets {
                if ws.lease.as_ref().is_some_and(|l| l.owner == actor) {
                    ws.lease = None;
                    names.push(name.clone());
                }
            }
            for name in &names {
                for req in proj.borrow_requests.values_mut() {
                    if req.status == BorrowRequestStatus::Pending && req.workset == *name {
                        req.status = BorrowRequestStatus::Cancelled;
                        req.resolved_by = Some("system".to_string());
                        req.resolution_note = Some("Workset lease released; borrow directly".to_string());
                    }
                }
            }
            names
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(released)
    }

    /// Pulls an incremental `DeltaSyncPacket` containing all revisions after `since_revision`
    /// plus a deterministic compacted net-operation set so local caches can fast-forward.
    pub fn pull_delta_since(&self, project_id: &str, actor: &str, since_revision: u64) -> Result<DeltaSyncPacket, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "pull delta sync packet")?;
        if since_revision > proj.revision {
            return Err(WorkshareError::InvalidBaseRevision { base: since_revision, current: proj.revision });
        }
        // Track pre-existing element -> workset ownership as of `since_revision` so deletions and
        // cross-workset moves always report their source workset in `changed_worksets`.
        let mut elem_workset: BTreeMap<String, String> = BTreeMap::new();
        for rev in proj.history.iter().filter(|r| r.revision <= since_revision) {
            for op in &rev.ops {
                match op {
                    DeltaOp::Upsert { id, workset, .. } => {
                        elem_workset.insert(id.clone(), workset.clone());
                    }
                    DeltaOp::Delete { id } => {
                        elem_workset.remove(id);
                    }
                }
            }
        }
        let revisions: Vec<RevisionEntry> = proj.history.iter().filter(|r| r.revision > since_revision).cloned().collect();
        let mut net_ops: BTreeMap<String, DeltaOp> = BTreeMap::new();
        let mut changed_worksets: BTreeSet<String> = BTreeSet::new();
        for rev in &revisions {
            for op in &rev.ops {
                match op {
                    DeltaOp::Upsert { id, workset, .. } => {
                        if let Some(prev_ws) = elem_workset.get(id)
                            && prev_ws != workset
                        {
                            changed_worksets.insert(prev_ws.clone());
                        }
                        changed_worksets.insert(workset.clone());
                        elem_workset.insert(id.clone(), workset.clone());
                        net_ops.insert(id.clone(), op.clone());
                    }
                    DeltaOp::Delete { id } => {
                        if let Some(prev_ws) = elem_workset.remove(id) {
                            changed_worksets.insert(prev_ws);
                        }
                        net_ops.insert(id.clone(), op.clone());
                    }
                }
            }
        }
        Ok(DeltaSyncPacket {
            project_id: proj.id.clone(),
            from_revision: since_revision,
            to_revision: proj.revision,
            model_sha256: proj.sha256()?,
            revisions,
            compacted_ops: net_ops.into_values().collect(),
            changed_worksets: changed_worksets.into_iter().collect(),
        })
    }

    /// Creates a BCF-compatible coordination issue (`Reviewer`, `Editor`, or `Admin`).
    pub fn create_issue(
        &mut self,
        project_id: &str,
        actor: &str,
        input: CreateIssueInput,
        now_s: u64,
    ) -> Result<CoordinationIssue, WorkshareError> {
        let title = check_clean_single_line("title", &input.title, 200)?;
        let description = check_clean_text("description", &input.description, MAX_TEXT_FIELD_LEN, true)?;
        let due_date = match input.due_date {
            Some(ref d) if !d.trim().is_empty() => Some(validate_iso_date(d)?),
            _ => None,
        };
        if let Some(ref vp) = input.viewpoint {
            vp.validate()?;
        }
        if input.element_ids.len() > MAX_ISSUE_ELEMENTS {
            return Err(WorkshareError::InvalidInput(format!("element_ids exceeds max count {MAX_ISSUE_ELEMENTS}")));
        }
        let mut elem_set = BTreeSet::new();
        for eid in input.element_ids {
            elem_set.insert(check_clean_single_line("element_id", &eid, 128)?);
        }

        let prev = self.projects.get(project_id).cloned();
        let issue = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "create coordination issue")?;
            let assignee = match input.assignee {
                Some(ref a) if !a.trim().is_empty() => {
                    let clean = check_clean_single_line("assignee", a, 128)?;
                    if !proj.members.contains_key(&clean) {
                        return Err(WorkshareError::InvalidInput(format!("assignee `{clean}` is not a project member")));
                    }
                    Some(clean)
                }
                _ => None,
            };
            let id = next_id(proj, "ISS");
            let issue = CoordinationIssue {
                id: id.clone(),
                title,
                description,
                kind: input.kind,
                priority: input.priority,
                status: IssueStatus::Open,
                created_by: actor.to_string(),
                created_at_s: now_s,
                updated_at_s: now_s,
                assignee,
                due_date,
                element_ids: elem_set.into_iter().collect(),
                viewpoint: input.viewpoint,
                clash_fingerprint: None,
                comments: Vec::new(),
            };
            proj.issues.insert(id, issue.clone());
            issue
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(issue)
    }

    /// Appends a comment to a coordination issue (`Reviewer`, `Editor`, or `Admin`).
    pub fn add_issue_comment(
        &mut self,
        project_id: &str,
        actor: &str,
        issue_id: &str,
        body: impl Into<String>,
        now_s: u64,
    ) -> Result<IssueComment, WorkshareError> {
        let clean_body = check_clean_text("body", &body.into(), MAX_TEXT_FIELD_LEN, false)?;
        let prev = self.projects.get(project_id).cloned();
        let comment = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "comment on coordination issue")?;
            if !proj.issues.contains_key(issue_id) {
                return Err(WorkshareError::NotFound(format!("issue `{issue_id}` not found")));
            }
            let cid = next_id(proj, "CMT");
            let issue = proj.issues.get_mut(issue_id).expect("verified exists");
            let comment = IssueComment { id: cid, author: actor.to_string(), body: clean_body, created_at_s: now_s };
            issue.comments.push(comment.clone());
            issue.updated_at_s = now_s;
            comment
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(comment)
    }

    /// Transitions an issue's status (and optionally updates assignee and appends a note comment).
    pub fn transition_issue(
        &mut self,
        project_id: &str,
        actor: &str,
        issue_id: &str,
        input: TransitionIssueInput,
        now_s: u64,
    ) -> Result<CoordinationIssue, WorkshareError> {
        let TransitionIssueInput { status: new_status, assignee, note } = input;
        let clean_note = match note {
            Some(ref n) if !n.trim().is_empty() => Some(check_clean_text("note", n, MAX_TEXT_FIELD_LEN, false)?),
            _ => None,
        };
        let prev = self.projects.get(project_id).cloned();
        let updated = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let role = proj.require_role(actor, Role::can_read_live, "transition coordination issue")?;
            let existing = proj.issues.get(issue_id).ok_or_else(|| WorkshareError::NotFound(format!("issue `{issue_id}` not found")))?;
            let is_creator_or_assignee = existing.created_by == actor || existing.assignee.as_deref() == Some(actor);
            if !role.can_edit() && !is_creator_or_assignee {
                return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "transition coordination issue" });
            }
            if !existing.status.can_transition_to(new_status) {
                return Err(WorkshareError::Conflict(format!(
                    "cannot transition issue `{issue_id}` from {:?} to {:?}",
                    existing.status, new_status
                )));
            }
            let resolved_assignee = match assignee {
                Some(Some(ref a)) if !a.trim().is_empty() => {
                    let clean = check_clean_single_line("assignee", a, 128)?;
                    if !proj.members.contains_key(&clean) {
                        return Err(WorkshareError::InvalidInput(format!("assignee `{clean}` is not a project member")));
                    }
                    Some(Some(clean))
                }
                Some(_) => Some(None),
                None => None,
            };
            let maybe_cid = if clean_note.is_some() { Some(next_id(proj, "CMT")) } else { None };
            let issue = proj.issues.get_mut(issue_id).expect("verified exists");
            issue.status = new_status;
            if let Some(a) = resolved_assignee {
                issue.assignee = a;
            }
            if let (Some(cid), Some(body)) = (maybe_cid, clean_note) {
                issue.comments.push(IssueComment { id: cid, author: actor.to_string(), body, created_at_s: now_s });
            }
            issue.updated_at_s = now_s;
            issue.clone()
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(updated)
    }

    /// Lists coordination issues for a project (optionally filtered by status).
    pub fn list_issues(
        &self,
        project_id: &str,
        actor: &str,
        status: Option<IssueStatus>,
    ) -> Result<Vec<CoordinationIssue>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list coordination issues")?;
        Ok(proj.issues.values().filter(|i| status.is_none_or(|s| i.status == s)).cloned().collect())
    }

    /// Runs automated 3D AABB clash detection across worksets on live elements carrying
    /// `bbox_min` / `bbox_max` properties, optionally auto-creating deduplicated `Clash` issues
    /// with auto-framed 3D viewpoints.
    pub fn run_clash_check(
        &mut self,
        project_id: &str,
        actor: &str,
        input: &ClashCheckInput,
        now_s: u64,
    ) -> Result<Vec<ClashFinding>, WorkshareError> {
        let workset_a = input.workset_a.as_deref();
        let workset_b = input.workset_b.as_deref();
        let tolerance_m = input.tolerance_m;
        let auto_create_issues = input.auto_create_issues;
        if !tolerance_m.is_finite() || !(0.0..=MAX_CLASH_TOLERANCE_M).contains(&tolerance_m) {
            return Err(WorkshareError::InvalidInput(format!("tolerance_m must be finite and in 0.0..={MAX_CLASH_TOLERANCE_M}")));
        }
        let prev = self.projects.get(project_id).cloned();
        let findings = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "run clash check")?;
            if let Some(wa) = workset_a
                && !proj.worksets.contains_key(wa)
            {
                return Err(WorkshareError::WorksetNotFound(wa.to_string()));
            }
            if let Some(wb) = workset_b
                && !proj.worksets.contains_key(wb)
            {
                return Err(WorkshareError::WorksetNotFound(wb.to_string()));
            }
            if workset_a.is_some() && workset_a == workset_b {
                return Err(WorkshareError::InvalidInput("workset_a and workset_b must be distinct worksets".to_string()));
            }

            let boxed: Vec<(&ElementRecord, [f64; 3], [f64; 3])> = proj
                .elements
                .values()
                .filter(|e| match (workset_a, workset_b) {
                    (Some(wa), Some(wb)) => e.workset == wa || e.workset == wb,
                    _ => true,
                })
                .filter_map(|e| extract_aabb(&e.properties).map(|(bmin, bmax)| (e, bmin, bmax)))
                .collect();
            if boxed.len() > MAX_CLASH_ELEMENTS {
                return Err(WorkshareError::InvalidInput(format!(
                    "clash check element count {} exceeds max limit {MAX_CLASH_ELEMENTS}; narrow workset filters",
                    boxed.len()
                )));
            }

            let mut existing_by_fp: BTreeMap<String, String> = proj
                .issues
                .values()
                .filter(|i| i.kind == IssueKind::Clash && i.status != IssueStatus::Closed)
                .filter_map(|i| i.clash_fingerprint.clone().map(|fp| (fp, i.id.clone())))
                .collect();

            let half_tol = tolerance_m * 0.5;
            let mut raw_clashes: Vec<ClashFinding> = Vec::new();
            'outer: for i in 0..boxed.len() {
                for j in (i + 1)..boxed.len() {
                    let (ea, min_a, max_a) = boxed[i];
                    let (eb, min_b, max_b) = boxed[j];
                    if ea.workset == eb.workset {
                        continue;
                    }
                    let matches_filter = match (workset_a, workset_b) {
                        (Some(wa), Some(wb)) => (ea.workset == wa && eb.workset == wb) || (ea.workset == wb && eb.workset == wa),
                        (Some(wa), None) => ea.workset == wa || eb.workset == wa,
                        (None, Some(wb)) => ea.workset == wb || eb.workset == wb,
                        (None, None) => true,
                    };
                    if !matches_filter {
                        continue;
                    }
                    let omin = [
                        (min_a[0] - half_tol).max(min_b[0] - half_tol),
                        (min_a[1] - half_tol).max(min_b[1] - half_tol),
                        (min_a[2] - half_tol).max(min_b[2] - half_tol),
                    ];
                    let omax = [
                        (max_a[0] + half_tol).min(max_b[0] + half_tol),
                        (max_a[1] + half_tol).min(max_b[1] + half_tol),
                        (max_a[2] + half_tol).min(max_b[2] + half_tol),
                    ];
                    let dx = omax[0] - omin[0];
                    let dy = omax[1] - omin[1];
                    let dz = omax[2] - omin[2];
                    if dx > 1e-6 && dy > 1e-6 && dz > 1e-6 {
                        let vol = dx * dy * dz;
                        let centroid = [(omin[0] + omax[0]) * 0.5, (omin[1] + omax[1]) * 0.5, (omin[2] + omax[2]) * 0.5];
                        if !vol.is_finite() || !centroid.iter().all(|v| v.is_finite()) {
                            continue;
                        }
                        let (first, second) = if ea.id <= eb.id { (ea, eb) } else { (eb, ea) };
                        let fp = format!("{}::{}", first.id, second.id);
                        raw_clashes.push(ClashFinding {
                            element_a: first.id.clone(),
                            workset_a: first.workset.clone(),
                            element_b: second.id.clone(),
                            workset_b: second.workset.clone(),
                            overlap_min_m: omin,
                            overlap_max_m: omax,
                            overlap_volume_m3: vol,
                            centroid_m: centroid,
                            fingerprint: fp,
                            issue_id: None,
                        });
                        if raw_clashes.len() >= MAX_CLASH_FINDINGS {
                            break 'outer;
                        }
                    }
                }
            }

            if auto_create_issues {
                for finding in &mut raw_clashes {
                    if let Some(existing_id) = existing_by_fp.get(&finding.fingerprint) {
                        finding.issue_id = Some(existing_id.clone());
                        continue;
                    }
                    let id = next_id(proj, "ISS");
                    let c = finding.centroid_m;
                    let pad = 1.5;
                    let candidate_vp = IssueViewpoint {
                        camera_position_m: [c[0] + 3.0, c[1] - 3.0, c[2] + 2.0],
                        camera_target_m: c,
                        camera_up: [0.0, 0.0, 1.0],
                        section_box_min_m: Some([
                            finding.overlap_min_m[0] - pad,
                            finding.overlap_min_m[1] - pad,
                            finding.overlap_min_m[2] - pad,
                        ]),
                        section_box_max_m: Some([
                            finding.overlap_max_m[0] + pad,
                            finding.overlap_max_m[1] + pad,
                            finding.overlap_max_m[2] + pad,
                        ]),
                    };
                    let viewpoint = if candidate_vp.validate().is_ok() { Some(candidate_vp) } else { None };
                    let issue = CoordinationIssue {
                        id: id.clone(),
                        title: format!(
                            "Clash: {} ({}) vs {} ({})",
                            finding.element_a, finding.workset_a, finding.element_b, finding.workset_b
                        ),
                        description: format!(
                            "Automated 3D AABB clash detected (overlap {:.4} m^3, tolerance {:.3} m).",
                            finding.overlap_volume_m3, tolerance_m
                        ),
                        kind: IssueKind::Clash,
                        priority: IssuePriority::High,
                        status: IssueStatus::Open,
                        created_by: actor.to_string(),
                        created_at_s: now_s,
                        updated_at_s: now_s,
                        assignee: None,
                        due_date: None,
                        element_ids: vec![finding.element_a.clone(), finding.element_b.clone()],
                        viewpoint,
                        clash_fingerprint: Some(finding.fingerprint.clone()),
                        comments: Vec::new(),
                    };
                    proj.issues.insert(id.clone(), issue);
                    existing_by_fp.insert(finding.fingerprint.clone(), id.clone());
                    finding.issue_id = Some(id);
                }
            }
            raw_clashes
        };
        if auto_create_issues {
            self.persist_or_rollback_project(project_id, prev)?;
        }
        Ok(findings)
    }

    /// Lists revision history entries (optionally after `since_revision`, capped at `1..=500`).
    pub fn list_revisions(
        &self,
        project_id: &str,
        actor: &str,
        since_revision: Option<u64>,
        limit: usize,
    ) -> Result<Vec<RevisionEntry>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list revisions")?;
        let since = since_revision.unwrap_or(0);
        if since > proj.revision {
            return Err(WorkshareError::InvalidBaseRevision { base: since, current: proj.revision });
        }
        let cap = limit.clamp(1, 500);
        Ok(proj.history.iter().filter(|r| r.revision > since).take(cap).cloned().collect())
    }

    /// Reconstructs the exact model state at any historical `target_revision` (including `0`)
    /// and verifies its SHA-256 digest against the recorded immutable `RevisionEntry`.
    pub fn reconstruct_model_at_revision(
        &self,
        project_id: &str,
        actor: &str,
        target_revision: u64,
    ) -> Result<(BTreeMap<String, ElementRecord>, String), WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "reconstruct model at revision")?;
        if target_revision > proj.revision {
            return Err(WorkshareError::InvalidBaseRevision { base: target_revision, current: proj.revision });
        }
        let mut elements: BTreeMap<String, ElementRecord> = BTreeMap::new();
        let mut expected_sha: Option<&str> = None;
        for rev in &proj.history {
            if rev.revision > target_revision {
                break;
            }
            for op in &rev.ops {
                match op {
                    DeltaOp::Upsert { id, category, workset, properties } => {
                        elements.insert(
                            id.clone(),
                            ElementRecord {
                                id: id.clone(),
                                category: category.clone(),
                                workset: workset.clone(),
                                properties: properties.clone(),
                                updated_at_rev: rev.revision,
                                updated_by: rev.author.clone(),
                            },
                        );
                    }
                    DeltaOp::Delete { id } => {
                        elements.remove(id);
                    }
                }
            }
            if rev.revision == target_revision {
                expected_sha = Some(rev.sha256.as_str());
            }
        }
        let computed = compute_elements_sha256(&elements)?;
        if let Some(exp) = expected_sha
            && computed != exp
        {
            return Err(WorkshareError::Persistence(format!(
                "revision {target_revision} sha256 mismatch: expected {exp}, computed {computed}"
            )));
        }
        Ok((elements, computed))
    }

    /// Admin-only forward rollback: restores the live model to the exact state of `target_revision`
    /// by appending a new immutable revision (`current + 1`), never rewriting history.
    pub fn restore_revision(
        &mut self,
        project_id: &str,
        actor: &str,
        target_revision: u64,
        reason: impl Into<String>,
        now_s: u64,
    ) -> Result<SyncOutcome, WorkshareError> {
        let clean_reason = check_clean_single_line("reason", &reason.into(), 300)?;
        // Enforce Admin-only RBAC BEFORE doing O(history) reconstruction or returning range errors.
        {
            let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "restore model revision")?;
        }
        let (target_elements, _) = self.reconstruct_model_at_revision(project_id, actor, target_revision)?;
        let prev = self.projects.get(project_id).cloned();
        let outcome = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            // Block rollback if any workset is actively borrowed by another user.
            for (ws_name, ws) in &proj.worksets {
                if let Some(lease) = &ws.lease
                    && lease.expires_at_s > now_s
                    && lease.owner != actor
                {
                    return Err(WorkshareError::WorksetLocked {
                        workset: ws_name.clone(),
                        owner: lease.owner.clone(),
                        expires_at_s: lease.expires_at_s,
                    });
                }
            }

            let parent_rev = proj.revision;
            let new_rev = parent_rev.checked_add(1).ok_or_else(|| WorkshareError::InvalidInput("revision counter overflow".to_string()))?;

            let mut ops = Vec::new();
            for id in proj.elements.keys() {
                if !target_elements.contains_key(id) {
                    ops.push(DeltaOp::Delete { id: id.clone() });
                }
            }
            let mut next_elements = BTreeMap::new();
            for (id, mut rec) in target_elements {
                match proj.elements.get(&id) {
                    Some(cur) if cur.category == rec.category && cur.workset == rec.workset && cur.properties == rec.properties => {
                        // Preserve live element's existing revision/author metadata so replay of `ops`
                        // reproduces the exact SHA-256 hash stored on `RevisionEntry`.
                        next_elements.insert(id, cur.clone());
                    }
                    _ => {
                        ops.push(DeltaOp::Upsert {
                            id: rec.id.clone(),
                            category: rec.category.clone(),
                            workset: rec.workset.clone(),
                            properties: rec.properties.clone(),
                        });
                        rec.updated_at_rev = new_rev;
                        rec.updated_by = actor.to_string();
                        next_elements.insert(id, rec);
                    }
                }
            }

            proj.elements = next_elements;
            proj.revision = new_rev;
            let sha256 = proj.sha256()?;
            let applied_ops = ops.len();
            proj.history.push(RevisionEntry {
                revision: new_rev,
                parent_revision: parent_rev,
                author: actor.to_string(),
                timestamp_s: now_s,
                summary: format!("Restore to revision {target_revision}: {clean_reason}"),
                ops,
                sha256: sha256.clone(),
            });
            SyncOutcome { new_revision: new_rev, sha256, applied_ops, auto_merged_from_rev: None }
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(outcome)
    }

    /// Shares a frozen Design Collaboration Package referencing an existing `PublishSnapshot`
    /// and one or more discipline worksets (`Admin` only).
    pub fn share_design_package(
        &mut self,
        project_id: &str,
        actor: &str,
        input: SharePackageInput,
        now_s: u64,
    ) -> Result<DesignPackage, WorkshareError> {
        let SharePackageInput { name, snapshot_tag, worksets, notes } = input;
        let clean_name = check_clean_single_line("name", &name, 160)?;
        let clean_notes = check_clean_text("notes", &notes, MAX_TEXT_FIELD_LEN, true)?;
        if worksets.is_empty() {
            return Err(WorkshareError::InvalidInput("design package must include at least one workset".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let pkg = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "share design package")?;
            if proj.design_packages.values().any(|p| p.name.eq_ignore_ascii_case(&clean_name)) {
                return Err(WorkshareError::Conflict(format!("design package `{clean_name}` already exists")));
            }
            let snap = proj.snapshots.get(&snapshot_tag).ok_or_else(|| WorkshareError::SnapshotNotFound(snapshot_tag.clone()))?.clone();
            let mut ws_set = BTreeSet::new();
            for w in worksets {
                let wt = w.trim().to_string();
                if !proj.worksets.contains_key(&wt) {
                    return Err(WorkshareError::WorksetNotFound(wt));
                }
                ws_set.insert(wt);
            }
            let id = next_id(proj, "PKG");
            let pkg = DesignPackage {
                id: id.clone(),
                name: clean_name,
                snapshot_tag: snap.tag,
                snapshot_revision: snap.revision,
                snapshot_sha256: snap.sha256,
                worksets: ws_set.into_iter().collect(),
                shared_by: actor.to_string(),
                shared_at_s: now_s,
                notes: clean_notes,
                consumptions: Vec::new(),
            };
            proj.design_packages.insert(id, pkg.clone());
            pkg
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(pkg)
    }

    /// Consumes a shared Design Collaboration Package into a team's workflow (`Editor` or `Admin`).
    pub fn consume_design_package(
        &mut self,
        project_id: &str,
        actor: &str,
        package_id: &str,
        note: impl Into<String>,
        now_s: u64,
    ) -> Result<DesignPackage, WorkshareError> {
        let clean_note = check_clean_text("note", &note.into(), 500, true)?;
        let prev = self.projects.get(project_id).cloned();
        let pkg = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "consume design package")?;
            let pkg = proj
                .design_packages
                .get_mut(package_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("design package `{package_id}` not found")))?;
            if pkg.consumptions.iter().any(|c| c.consumer == actor) {
                return Err(WorkshareError::Conflict(format!("user `{actor}` already consumed design package `{package_id}`")));
            }
            pkg.consumptions.push(PackageConsumption { consumer: actor.to_string(), consumed_at_s: now_s, note: clean_note });
            pkg.clone()
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(pkg)
    }

    /// Lists shared Design Collaboration Packages (accessible to all project members including `Viewer`).
    pub fn list_design_packages(&self, project_id: &str, actor: &str) -> Result<Vec<DesignPackage>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, |_| true, "list design packages")?;
        Ok(proj.design_packages.values().cloned().collect())
    }
}
