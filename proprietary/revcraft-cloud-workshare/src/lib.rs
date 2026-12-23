//! Private, self-hostable team cloud worksharing engine for RevCraft Studio.
//!
//! Provides Revit Cloud / BIM Collaborate parity without any third-party cloud lock-in:
//! - Central model hosting with SHA-256 content integrity & atomic on-disk persistence
//! - Discipline worksets with exclusive borrow/release locking, lease TTLs, and admin force-relinquish
//! - Incremental delta sync with optimistic concurrency, automatic non-overlapping merge, and explicit conflict resolution
//! - Immutable revision history & named Publish Snapshots with diffing
//! - Project-level RBAC (`Admin`, `Editor`, `Reviewer`, `Viewer`)

#![forbid(unsafe_code)]

pub mod auth;
pub mod bcf_zip;
pub mod blob_store;
pub mod client;
pub mod oidc_discovery;
pub mod phase4;
pub mod phase5;
pub mod phase6;
pub mod phase9;
pub mod server;
pub mod sqlite_store;
pub mod webhook_worker;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Role-based access control levels for a hosted project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Reviewer,
    Editor,
    Admin,
}

impl Role {
    pub const fn can_read_live(self) -> bool {
        matches!(self, Self::Reviewer | Self::Editor | Self::Admin)
    }

    pub const fn can_edit(self) -> bool {
        matches!(self, Self::Editor | Self::Admin)
    }

    pub const fn can_publish(self) -> bool {
        matches!(self, Self::Admin)
    }

    pub const fn can_admin(self) -> bool {
        matches!(self, Self::Admin)
    }
}

/// Canonical BIM element stored in the central model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementRecord {
    pub id: String,
    pub category: String,
    pub workset: String,
    pub properties: BTreeMap<String, Value>,
    pub updated_at_rev: u64,
    pub updated_by: String,
}

/// Active exclusive lease on a workset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorksetLease {
    pub owner: String,
    pub acquired_at_s: u64,
    pub expires_at_s: u64,
}

/// Discipline workset partitioning elements for concurrent editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workset {
    pub name: String,
    pub lease: Option<WorksetLease>,
}

/// Atomic change operation submitted inside a `SyncDelta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DeltaOp {
    Upsert { id: String, category: String, workset: String, properties: BTreeMap<String, Value> },
    Delete { id: String },
}

impl DeltaOp {
    pub fn element_id(&self) -> &str {
        match self {
            Self::Upsert { id, .. } | Self::Delete { id } => id,
        }
    }
}

/// Explicit resolution strategy when a `SyncDelta` collides with a newer central revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum ConflictResolution {
    KeepTheirs,
    ForceMine,
    MergeProperties { merged_properties: BTreeMap<String, Value> },
}

/// Structured conflict returned when two users edit the same element concurrently.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncConflict {
    pub element_id: String,
    pub workset: String,
    pub central_revision: u64,
    pub central_author: String,
    pub central_record: Option<ElementRecord>,
    pub incoming_op: DeltaOp,
}

/// Immutable history record appended on every successful sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevisionEntry {
    pub revision: u64,
    pub parent_revision: u64,
    pub author: String,
    pub timestamp_s: u64,
    pub summary: String,
    pub ops: Vec<DeltaOp>,
    pub sha256: String,
}

/// Named, immutable published milestone snapshot (e.g. `DD-50%`, `IFC-Issue-01`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishSnapshot {
    pub tag: String,
    pub revision: u64,
    pub published_by: String,
    pub published_at_s: u64,
    pub notes: String,
    pub sha256: String,
    pub elements: BTreeMap<String, ElementRecord>,
}

/// Diff summary between two revisions or snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
}

/// Result of `sync_delta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncOutcome {
    pub new_revision: u64,
    pub sha256: String,
    pub applied_ops: usize,
    pub auto_merged_from_rev: Option<u64>,
}

/// Domain errors for cloud worksharing operations.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkshareError {
    ProjectNotFound(String),
    ProjectAlreadyExists(String),
    Unauthenticated(String),
    Unauthorized { user: String, action: &'static str },
    WorksetNotFound(String),
    WorksetAlreadyExists(String),
    WorksetLocked { workset: String, owner: String, expires_at_s: u64 },
    InvalidBaseRevision { base: u64, current: u64 },
    Conflicts(Vec<SyncConflict>),
    SnapshotAlreadyExists(String),
    SnapshotNotFound(String),
    NotFound(String),
    Conflict(String),
    InvalidInput(String),
    Persistence(String),
}

impl fmt::Display for WorkshareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProjectNotFound(id) => write!(f, "project `{id}` not found"),
            Self::ProjectAlreadyExists(id) => write!(f, "project `{id}` already exists"),
            Self::Unauthenticated(msg) => write!(f, "authentication required: {msg}"),
            Self::Unauthorized { user, action } => write!(f, "user `{user}` is not authorized to {action}"),
            Self::WorksetNotFound(w) => write!(f, "workset `{w}` not found"),
            Self::WorksetAlreadyExists(w) => write!(f, "workset `{w}` already exists"),
            Self::WorksetLocked { workset, owner, expires_at_s } => {
                write!(f, "workset `{workset}` is borrowed by `{owner}` until epoch {expires_at_s}")
            }
            Self::InvalidBaseRevision { base, current } => {
                write!(f, "base_revision {base} exceeds central revision {current}")
            }
            Self::Conflicts(cs) => write!(f, "{} sync conflict(s) require explicit resolution", cs.len()),
            Self::SnapshotAlreadyExists(t) => write!(f, "publish snapshot `{t}` already exists"),
            Self::SnapshotNotFound(t) => write!(f, "publish snapshot `{t}` not found"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Conflict(msg) => write!(f, "conflict: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Persistence(msg) => write!(f, "persistence error: {msg}"),
        }
    }
}

impl std::error::Error for WorkshareError {}

/// Hosted central model state for a single project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostedProject {
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub members: BTreeMap<String, Role>,
    pub worksets: BTreeMap<String, Workset>,
    pub elements: BTreeMap<String, ElementRecord>,
    pub history: Vec<RevisionEntry>,
    pub snapshots: BTreeMap<String, PublishSnapshot>,
    #[serde(default)]
    pub borrow_requests: BTreeMap<String, phase4::BorrowRequest>,
    #[serde(default)]
    pub issues: BTreeMap<String, phase4::CoordinationIssue>,
    #[serde(default)]
    pub design_packages: BTreeMap<String, phase4::DesignPackage>,
    #[serde(default)]
    pub artifacts: BTreeMap<String, phase5::ModelArtifact>,
    #[serde(default)]
    pub linked_models: BTreeMap<String, phase5::LinkedModelRef>,
    #[serde(default)]
    pub audit_chain: Vec<phase5::AuditChainEntry>,
    #[serde(default)]
    pub webhooks: BTreeMap<String, phase5::WebhookSubscription>,
    #[serde(default)]
    pub submittals: BTreeMap<String, phase6::SubmittalRecord>,
    #[serde(default)]
    pub clash_exclusion_rules: BTreeMap<String, phase9::ClashExclusionRule>,
    #[serde(default)]
    pub clash_triages: BTreeMap<String, phase9::ClashTriageRecord>,
    #[serde(default)]
    pub transmittals: BTreeMap<String, phase9::TransmittalPackage>,
    #[serde(default)]
    pub presence: BTreeMap<String, phase9::PresenceEntry>,
    #[serde(default)]
    pub next_seq: u64,
}

impl HostedProject {
    pub fn sha256(&self) -> Result<String, WorkshareError> {
        compute_elements_sha256(&self.elements)
    }

    fn require_role(&self, user: &str, check: impl Fn(Role) -> bool, action: &'static str) -> Result<Role, WorkshareError> {
        match self.members.get(user).copied() {
            Some(role) if check(role) => Ok(role),
            _ => Err(WorkshareError::Unauthorized { user: user.to_string(), action }),
        }
    }

    fn active_lease(&self, workset: &str, now_s: u64) -> Option<&WorksetLease> {
        self.worksets.get(workset)?.lease.as_ref().filter(|l| l.expires_at_s > now_s)
    }
}

/// Self-hostable central worksharing hub with optional atomic JSON persistence.
///
/// **Phase 1 Trust Boundary:** `actor` and `now_s` are caller-supplied; Phase 2's
/// self-hosted HTTP/WebSocket server will derive both from verified auth tokens and
/// server wall-clock time before calling into `CentralHub`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CentralHub {
    pub projects: BTreeMap<String, HostedProject>,
    #[serde(skip)]
    storage_path: Option<PathBuf>,
}

static PERSIST_TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl CentralHub {
    /// Create an in-memory central hub.
    pub fn new_in_memory() -> Self {
        Self::default()
    }

    pub(crate) fn export_project(&self, project_id: &str) -> Result<&HostedProject, WorkshareError> {
        self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))
    }

    pub(crate) fn import_project(&mut self, project: HostedProject) {
        self.projects.insert(project.id.clone(), project);
    }

    /// Open or initialize a file-backed central hub on disk.
    pub fn open_file(path: impl AsRef<Path>) -> Result<Self, WorkshareError> {
        let path = path.as_ref().to_path_buf();
        if path.exists() {
            let raw = std::fs::read_to_string(&path).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
            let mut hub: Self = serde_json::from_str(&raw).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
            hub.storage_path = Some(path);
            Ok(hub)
        } else {
            let hub = Self { projects: BTreeMap::new(), storage_path: Some(path) };
            hub.persist()?;
            Ok(hub)
        }
    }

    /// Atomically flush hub state to disk (unique temp file + `sync_all` + `rename`) if file-backed.
    pub fn persist(&self) -> Result<(), WorkshareError> {
        let Some(ref path) = self.storage_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        }
        let seq = PERSIST_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("hub");
        let tmp_name = format!(".{file_name}.tmp.{}.{seq}", std::process::id());
        let tmp = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
            _ => PathBuf::from(tmp_name),
        };
        let payload = serde_json::to_string_pretty(self).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        let write_res = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(payload.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(WorkshareError::Persistence(e.to_string()));
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(WorkshareError::Persistence(e.to_string()));
        }
        Ok(())
    }

    fn persist_or_rollback_project(&mut self, project_id: &str, prev: Option<HostedProject>) -> Result<(), WorkshareError> {
        if let Err(err) = self.persist() {
            match prev {
                Some(old) => {
                    self.projects.insert(project_id.to_string(), old);
                }
                None => {
                    self.projects.remove(project_id);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    /// Create a new hosted central project with default discipline worksets.
    pub fn create_project(
        &mut self,
        project_id: impl Into<String>,
        name: impl Into<String>,
        admin_user: impl Into<String>,
        now_s: u64,
    ) -> Result<&HostedProject, WorkshareError> {
        let id = project_id.into();
        let name = name.into();
        let admin = admin_user.into();
        if id.trim().is_empty() || name.trim().is_empty() || admin.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("project id, name, and admin user must be non-empty".to_string()));
        }
        if self.projects.contains_key(&id) {
            return Err(WorkshareError::ProjectAlreadyExists(id));
        }

        let mut members = BTreeMap::new();
        members.insert(admin.clone(), Role::Admin);

        let mut worksets = BTreeMap::new();
        for ws in ["Shared Levels & Grids", "Architecture", "Structure", "MEP"] {
            worksets.insert(ws.to_string(), Workset { name: ws.to_string(), lease: None });
        }

        let elements = BTreeMap::new();
        let sha256 = compute_elements_sha256(&elements)?;
        let project = HostedProject {
            id: id.clone(),
            name,
            revision: 0,
            members,
            worksets,
            elements,
            history: vec![RevisionEntry {
                revision: 0,
                parent_revision: 0,
                author: admin,
                timestamp_s: now_s,
                summary: "Initialized central model".to_string(),
                ops: Vec::new(),
                sha256,
            }],
            snapshots: BTreeMap::new(),
            borrow_requests: BTreeMap::new(),
            issues: BTreeMap::new(),
            design_packages: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            linked_models: BTreeMap::new(),
            audit_chain: Vec::new(),
            webhooks: BTreeMap::new(),
            submittals: BTreeMap::new(),
            clash_exclusion_rules: BTreeMap::new(),
            clash_triages: BTreeMap::new(),
            transmittals: BTreeMap::new(),
            presence: BTreeMap::new(),
            next_seq: 0,
        };
        self.projects.insert(id.clone(), project);
        self.persist_or_rollback_project(&id, None)?;
        self.projects.get(&id).ok_or(WorkshareError::ProjectNotFound(id))
    }

    /// Grant or update a user's RBAC role (requires `Admin`).
    pub fn set_member_role(
        &mut self,
        project_id: &str,
        actor: &str,
        target_user: impl Into<String>,
        role: Role,
    ) -> Result<(), WorkshareError> {
        let target = target_user.into();
        if target.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("target user must not be empty".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_admin, "manage project members")?;
        // Prevent demoting the sole remaining Admin so the project can never become orphaned.
        if role != Role::Admin && proj.members.get(&target) == Some(&Role::Admin) {
            let admin_count = proj.members.values().filter(|&&r| r == Role::Admin).count();
            if admin_count <= 1 {
                return Err(WorkshareError::InvalidInput("cannot demote the sole remaining Admin".to_string()));
            }
        }
        proj.members.insert(target, role);
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }

    /// Add a custom discipline workset (requires `Admin`).
    pub fn create_workset(&mut self, project_id: &str, actor: &str, workset_name: impl Into<String>) -> Result<(), WorkshareError> {
        let ws = workset_name.into();
        if ws.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("workset name must not be empty".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_admin, "create workset")?;
        if proj.worksets.contains_key(&ws) {
            return Err(WorkshareError::WorksetAlreadyExists(ws));
        }
        proj.worksets.insert(ws.clone(), Workset { name: ws, lease: None });
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }

    /// Borrow (exclusively lock) a workset for `ttl_s` seconds (requires `Editor` or `Admin`).
    pub fn borrow_workset(
        &mut self,
        project_id: &str,
        actor: &str,
        workset: &str,
        now_s: u64,
        ttl_s: u64,
    ) -> Result<WorksetLease, WorkshareError> {
        if ttl_s == 0 {
            return Err(WorkshareError::InvalidInput("lease ttl_s must be > 0".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_edit, "borrow workset")?;
        if let Some(active) = proj.active_lease(workset, now_s)
            && active.owner != actor
        {
            return Err(WorkshareError::WorksetLocked {
                workset: workset.to_string(),
                owner: active.owner.clone(),
                expires_at_s: active.expires_at_s,
            });
        }
        let ws = proj.worksets.get_mut(workset).ok_or_else(|| WorkshareError::WorksetNotFound(workset.to_string()))?;
        let lease = WorksetLease { owner: actor.to_string(), acquired_at_s: now_s, expires_at_s: now_s.saturating_add(ttl_s) };
        ws.lease = Some(lease.clone());
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(lease)
    }

    /// Relinquish a borrowed workset (owner or `Admin` force-relinquish).
    pub fn release_workset(&mut self, project_id: &str, actor: &str, workset: &str, force: bool) -> Result<(), WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let role = proj.require_role(actor, Role::can_edit, "release workset")?;
        let ws = proj.worksets.get_mut(workset).ok_or_else(|| WorkshareError::WorksetNotFound(workset.to_string()))?;
        if let Some(ref lease) = ws.lease
            && lease.owner != actor
            && !(force && role.can_admin())
        {
            return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "force-relinquish another user's workset" });
        }
        ws.lease = None;
        for req in proj.borrow_requests.values_mut() {
            if req.status == phase4::BorrowRequestStatus::Pending && req.workset == workset {
                req.status = phase4::BorrowRequestStatus::Cancelled;
                req.resolved_by = Some("system".to_string());
                req.resolution_note = Some("Workset lease released; borrow directly".to_string());
            }
        }
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }

    /// Synchronize an incremental `DeltaOp` batch against `base_revision`.
    ///
    /// - Enforces RBAC (`Editor` or `Admin`) and active workset leases.
    /// - Automatically merges non-overlapping edits made since `base_revision`.
    /// - Returns `WorkshareError::Conflicts` on same-element concurrent edits unless an explicit
    ///   `ConflictResolution` is provided for that element ID.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_delta(
        &mut self,
        project_id: &str,
        actor: &str,
        base_revision: u64,
        summary: impl Into<String>,
        ops: Vec<DeltaOp>,
        resolutions: &BTreeMap<String, ConflictResolution>,
        now_s: u64,
    ) -> Result<SyncOutcome, WorkshareError> {
        if ops.is_empty() {
            return Err(WorkshareError::InvalidInput("sync delta must contain at least one operation".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_edit, "sync changes to central model")?;
        if base_revision > proj.revision {
            return Err(WorkshareError::InvalidBaseRevision { base: base_revision, current: proj.revision });
        }

        // Validate workset existence & active borrow locks for every touched element
        // (including BOTH the existing element's current workset and the target workset on Upsert).
        let mut seen_ids = BTreeSet::new();
        for op in &ops {
            let eid = op.element_id();
            if eid.trim().is_empty() {
                return Err(WorkshareError::InvalidInput("element id must not be empty".to_string()));
            }
            if !seen_ids.insert(eid.to_string()) {
                return Err(WorkshareError::InvalidInput(format!("duplicate element id `{eid}` in single sync batch")));
            }
            let mut worksets_to_check: Vec<&str> = Vec::with_capacity(2);
            match op {
                DeltaOp::Upsert { id, workset, .. } => {
                    if !proj.worksets.contains_key(workset) {
                        return Err(WorkshareError::WorksetNotFound(workset.clone()));
                    }
                    worksets_to_check.push(workset.as_str());
                    if let Some(existing) = proj.elements.get(id)
                        && existing.workset != *workset
                    {
                        worksets_to_check.push(existing.workset.as_str());
                    }
                }
                DeltaOp::Delete { id } => {
                    if let Some(existing) = proj.elements.get(id) {
                        worksets_to_check.push(existing.workset.as_str());
                    }
                }
            }
            for ws_name in worksets_to_check {
                if let Some(active) = proj.active_lease(ws_name, now_s)
                    && active.owner != actor
                {
                    return Err(WorkshareError::WorksetLocked {
                        workset: ws_name.to_string(),
                        owner: active.owner.clone(),
                        expires_at_s: active.expires_at_s,
                    });
                }
            }
        }

        // Collect all element IDs mutated in central since `base_revision`.
        let mut mutated_since_base: BTreeMap<String, (u64, String)> = BTreeMap::new();
        for entry in proj.history.iter().filter(|h| h.revision > base_revision) {
            for hop in &entry.ops {
                mutated_since_base.insert(hop.element_id().to_string(), (entry.revision, entry.author.clone()));
            }
        }

        // Detect conflicts and stage resolved ops atomically.
        let mut conflicts = Vec::new();
        let mut staged_ops = Vec::new();
        for op in ops {
            let eid = op.element_id().to_string();
            if let Some((central_rev, central_author)) = mutated_since_base.get(&eid) {
                match resolutions.get(&eid) {
                    None => {
                        let existing = proj.elements.get(&eid).cloned();
                        let ws = existing
                            .as_ref()
                            .map(|e| e.workset.clone())
                            .or_else(|| match &op {
                                DeltaOp::Upsert { workset, .. } => Some(workset.clone()),
                                DeltaOp::Delete { .. } => None,
                            })
                            .unwrap_or_default();
                        conflicts.push(SyncConflict {
                            element_id: eid,
                            workset: ws,
                            central_revision: *central_rev,
                            central_author: central_author.clone(),
                            central_record: existing,
                            incoming_op: op,
                        });
                    }
                    Some(ConflictResolution::KeepTheirs) => {
                        // Drop incoming op for this element.
                    }
                    Some(ConflictResolution::ForceMine) => {
                        staged_ops.push(op);
                    }
                    Some(ConflictResolution::MergeProperties { merged_properties }) => match op {
                        DeltaOp::Upsert { id, category, workset, .. } => {
                            staged_ops.push(DeltaOp::Upsert { id, category, workset, properties: merged_properties.clone() });
                        }
                        DeltaOp::Delete { .. } => {
                            return Err(WorkshareError::InvalidInput(format!(
                                "cannot use MergeProperties resolution on Delete for `{eid}`"
                            )));
                        }
                    },
                }
            } else {
                staged_ops.push(op);
            }
        }

        if !conflicts.is_empty() {
            return Err(WorkshareError::Conflicts(conflicts));
        }

        let parent_revision = proj.revision;
        if staged_ops.is_empty() {
            let sha256 = proj.sha256()?;
            return Ok(SyncOutcome {
                new_revision: parent_revision,
                sha256,
                applied_ops: 0,
                auto_merged_from_rev: (base_revision < parent_revision).then_some(base_revision),
            });
        }
        let new_revision =
            parent_revision.checked_add(1).ok_or_else(|| WorkshareError::InvalidInput("central revision counter overflow".to_string()))?;
        for op in &staged_ops {
            match op {
                DeltaOp::Upsert { id, category, workset, properties } => {
                    proj.elements.insert(
                        id.clone(),
                        ElementRecord {
                            id: id.clone(),
                            category: category.clone(),
                            workset: workset.clone(),
                            properties: properties.clone(),
                            updated_at_rev: new_revision,
                            updated_by: actor.to_string(),
                        },
                    );
                }
                DeltaOp::Delete { id } => {
                    proj.elements.remove(id);
                }
            }
        }

        let sha256 = proj.sha256()?;
        let applied_ops = staged_ops.len();
        proj.revision = new_revision;
        proj.history.push(RevisionEntry {
            revision: new_revision,
            parent_revision,
            author: actor.to_string(),
            timestamp_s: now_s,
            summary: summary.into(),
            ops: staged_ops,
            sha256: sha256.clone(),
        });
        self.persist_or_rollback_project(project_id, prev)?;

        Ok(SyncOutcome {
            new_revision,
            sha256,
            applied_ops,
            auto_merged_from_rev: (base_revision < parent_revision).then_some(base_revision),
        })
    }

    /// Freeze an immutable named Publish Snapshot at the current central revision (`Admin` only).
    pub fn publish_snapshot(
        &mut self,
        project_id: &str,
        actor: &str,
        tag: impl Into<String>,
        notes: impl Into<String>,
        now_s: u64,
    ) -> Result<PublishSnapshot, WorkshareError> {
        let tag = tag.into();
        if tag.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("snapshot tag must not be empty".to_string()));
        }
        let prev = self.projects.get(project_id).cloned();
        let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_publish, "publish snapshot")?;
        if proj.snapshots.contains_key(&tag) {
            return Err(WorkshareError::SnapshotAlreadyExists(tag));
        }
        let snap = PublishSnapshot {
            tag: tag.clone(),
            revision: proj.revision,
            published_by: actor.to_string(),
            published_at_s: now_s,
            notes: notes.into(),
            sha256: proj.sha256()?,
            elements: proj.elements.clone(),
        };
        proj.snapshots.insert(tag, snap.clone());
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(snap)
    }

    /// Read live central elements (requires `Reviewer`, `Editor`, or `Admin`; `Viewer` is denied live state).
    pub fn read_live_model(&self, project_id: &str, actor: &str) -> Result<(u64, &BTreeMap<String, ElementRecord>), WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "read live work-in-progress model")?;
        Ok((proj.revision, &proj.elements))
    }

    /// Read a published milestone snapshot (allowed for all project members including `Viewer`).
    pub fn read_snapshot(&self, project_id: &str, actor: &str, tag: &str) -> Result<&PublishSnapshot, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, |_| true, "read published snapshot")?;
        proj.snapshots.get(tag).ok_or_else(|| WorkshareError::SnapshotNotFound(tag.to_string()))
    }

    /// Compute added, removed, and modified element IDs between two published snapshots.
    pub fn diff_snapshots(&self, project_id: &str, actor: &str, from_tag: &str, to_tag: &str) -> Result<SnapshotDiff, WorkshareError> {
        let a = self.read_snapshot(project_id, actor, from_tag)?;
        let b = self.read_snapshot(project_id, actor, to_tag)?;
        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut modified = Vec::new();
        for (id, rec_b) in &b.elements {
            match a.elements.get(id) {
                None => added.push(id.clone()),
                Some(rec_a)
                    if rec_a.category != rec_b.category || rec_a.properties != rec_b.properties || rec_a.workset != rec_b.workset =>
                {
                    modified.push(id.clone());
                }
                Some(_) => {}
            }
        }
        for id in a.elements.keys() {
            if !b.elements.contains_key(id) {
                removed.push(id.clone());
            }
        }
        Ok(SnapshotDiff { added, removed, modified })
    }
}

pub(crate) fn compute_elements_sha256(elements: &BTreeMap<String, ElementRecord>) -> Result<String, WorkshareError> {
    let bytes = serde_json::to_vec(elements).map_err(|e| WorkshareError::Persistence(format!("sha256 serialization failed: {e}")))?;
    let mut ctx = Context::new(&SHA256);
    ctx.update(&bytes);
    let digest = ctx.finish();
    let mut hex = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn props(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect()
    }

    #[test]
    fn multi_user_workset_borrowing_auto_merge_and_conflict_resolution() {
        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p1", "Brooklyn Tower", "alice", 1000).unwrap();
        hub.set_member_role("p1", "alice", "bob", Role::Editor).unwrap();
        hub.set_member_role("p1", "alice", "carol", Role::Editor).unwrap();

        // Bob borrows Architecture, Carol borrows Structure -> both succeed
        hub.borrow_workset("p1", "bob", "Architecture", 1001, 600).unwrap();
        hub.borrow_workset("p1", "carol", "Structure", 1002, 600).unwrap();

        // Carol cannot borrow Architecture while Bob's lease is active
        let err = hub.borrow_workset("p1", "carol", "Architecture", 1050, 600).unwrap_err();
        assert!(matches!(err, WorkshareError::WorksetLocked { ref owner, .. } if owner == "bob"));

        // Bob syncs Wall-1 at base_revision 0 -> rev 1
        let r1 = hub
            .sync_delta(
                "p1",
                "bob",
                0,
                "Add exterior wall",
                vec![DeltaOp::Upsert {
                    id: "wall-1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("length_m", json!(10.0)), ("thickness_mm", json!(200))]),
                }],
                &BTreeMap::new(),
                1060,
            )
            .unwrap();
        assert_eq!(r1.new_revision, 1);

        // Carol syncs Column-1 anchored to stale base_revision 0 -> non-overlapping auto-merge succeeds at rev 2!
        let r2 = hub
            .sync_delta(
                "p1",
                "carol",
                0,
                "Add corner column",
                vec![DeltaOp::Upsert {
                    id: "col-1".into(),
                    category: "Column".into(),
                    workset: "Structure".into(),
                    properties: props(&[("section", json!("W14x90"))]),
                }],
                &BTreeMap::new(),
                1070,
            )
            .unwrap();
        assert_eq!(r2.new_revision, 2);
        assert_eq!(r2.auto_merged_from_rev, Some(0));

        // Bob relinquishes Architecture so Carol can attempt an edit on Wall-1 from stale rev 1
        hub.release_workset("p1", "bob", "Architecture", false).unwrap();

        // Alice updates Wall-1 at rev 2 -> rev 3
        let r3 = hub
            .sync_delta(
                "p1",
                "alice",
                2,
                "Increase wall thickness to 250mm",
                vec![DeltaOp::Upsert {
                    id: "wall-1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("length_m", json!(10.0)), ("thickness_mm", json!(250))]),
                }],
                &BTreeMap::new(),
                1080,
            )
            .unwrap();
        assert_eq!(r3.new_revision, 3);

        // Carol tries to update Wall-1 from stale rev 1 -> structured SyncConflict (never silent overwrite!)
        let conflict_err = hub
            .sync_delta(
                "p1",
                "carol",
                1,
                "Set fire rating",
                vec![DeltaOp::Upsert {
                    id: "wall-1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("length_m", json!(10.0)), ("fire_rating_hr", json!(2))]),
                }],
                &BTreeMap::new(),
                1090,
            )
            .unwrap_err();
        assert!(matches!(conflict_err, WorkshareError::Conflicts(ref cs) if cs.len() == 1 && cs[0].element_id == "wall-1"));

        // Carol resolves explicitly via MergeProperties -> rev 4 preserves both thickness_mm=250 & fire_rating_hr=2
        let mut resolutions = BTreeMap::new();
        resolutions.insert(
            "wall-1".to_string(),
            ConflictResolution::MergeProperties {
                merged_properties: props(&[("length_m", json!(10.0)), ("thickness_mm", json!(250)), ("fire_rating_hr", json!(2))]),
            },
        );
        let r4 = hub
            .sync_delta(
                "p1",
                "carol",
                1,
                "Merge wall thickness and fire rating",
                vec![DeltaOp::Upsert {
                    id: "wall-1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[]),
                }],
                &resolutions,
                1095,
            )
            .unwrap();
        assert_eq!(r4.new_revision, 4);
        let (_, live) = hub.read_live_model("p1", "alice").unwrap();
        assert_eq!(live["wall-1"].properties["thickness_mm"], json!(250));
        assert_eq!(live["wall-1"].properties["fire_rating_hr"], json!(2));
    }

    #[test]
    fn rbac_publish_snapshots_diff_and_atomic_disk_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("central_hub.json");

        {
            let mut hub = CentralHub::open_file(&store_path).unwrap();
            hub.create_project("p2", "Civic Hall", "admin", 2000).unwrap();
            hub.set_member_role("p2", "admin", "viewer", Role::Viewer).unwrap();
            hub.set_member_role("p2", "admin", "reviewer", Role::Reviewer).unwrap();

            // Viewer cannot read live WIP model or sync
            assert!(matches!(hub.read_live_model("p2", "viewer"), Err(WorkshareError::Unauthorized { .. })));
            // Reviewer can read live WIP model, cannot edit
            assert!(hub.read_live_model("p2", "reviewer").is_ok());
            assert!(matches!(hub.borrow_workset("p2", "reviewer", "Architecture", 2001, 300), Err(WorkshareError::Unauthorized { .. })));

            hub.sync_delta(
                "p2",
                "admin",
                0,
                "Add initial slab",
                vec![DeltaOp::Upsert {
                    id: "floor-1".into(),
                    category: "Floor".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("area_m2", json!(120.0))]),
                }],
                &BTreeMap::new(),
                2010,
            )
            .unwrap();
            hub.publish_snapshot("p2", "admin", "SD-100", "Schematic Design issue", 2020).unwrap();

            hub.sync_delta(
                "p2",
                "admin",
                1,
                "Update slab & add beam",
                vec![
                    DeltaOp::Upsert {
                        id: "floor-1".into(),
                        category: "Floor".into(),
                        workset: "Architecture".into(),
                        properties: props(&[("area_m2", json!(135.0))]),
                    },
                    DeltaOp::Upsert {
                        id: "beam-1".into(),
                        category: "Beam".into(),
                        workset: "Structure".into(),
                        properties: props(&[("span_m", json!(8.5))]),
                    },
                ],
                &BTreeMap::new(),
                2030,
            )
            .unwrap();
            hub.publish_snapshot("p2", "admin", "DD-50", "Design Development 50%", 2040).unwrap();
        }

        // Reload from disk and verify Viewer can read snapshots & diff them
        let reloaded = CentralHub::open_file(&store_path).unwrap();
        let snap1 = reloaded.read_snapshot("p2", "viewer", "SD-100").unwrap();
        assert_eq!(snap1.revision, 1);
        assert_eq!(snap1.elements.len(), 1);

        let diff = reloaded.diff_snapshots("p2", "viewer", "SD-100", "DD-50").unwrap();
        assert_eq!(diff.added, vec!["beam-1"]);
        assert_eq!(diff.modified, vec!["floor-1"]);
        assert!(diff.removed.is_empty());
    }

    #[test]
    fn expired_lease_reclaims_and_admin_can_force_relinquish() {
        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p3", "Lab", "admin", 100).unwrap();
        hub.set_member_role("p3", "admin", "eng1", Role::Editor).unwrap();
        hub.set_member_role("p3", "admin", "eng2", Role::Editor).unwrap();

        hub.borrow_workset("p3", "eng1", "MEP", 100, 60).unwrap();
        // After expiry (t=161), eng2 cleanly reclaims the workset
        let lease = hub.borrow_workset("p3", "eng2", "MEP", 161, 600).unwrap();
        assert_eq!(lease.owner, "eng2");

        // eng1 cannot force-release eng2's lock, but admin can
        assert!(matches!(hub.release_workset("p3", "eng1", "MEP", true), Err(WorkshareError::Unauthorized { .. })));
        hub.release_workset("p3", "admin", "MEP", true).unwrap();
        assert!(hub.projects["p3"].worksets["MEP"].lease.is_none());
    }

    #[test]
    fn prevents_cross_workset_lock_bypass_and_covers_conflicts_rbac_and_sha256() {
        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p4", "Security Tower", "admin", 500).unwrap();
        hub.set_member_role("p4", "admin", "bob", Role::Editor).unwrap();
        hub.set_member_role("p4", "admin", "carol", Role::Editor).unwrap();

        // Sole admin cannot demote themselves
        assert!(matches!(hub.set_member_role("p4", "admin", "admin", Role::Editor), Err(WorkshareError::InvalidInput(_))));
        // Editor cannot publish snapshot (Admin-only per spec)
        assert!(matches!(hub.publish_snapshot("p4", "bob", "V1", "nope", 501), Err(WorkshareError::Unauthorized { .. })));
        // Input validation edge cases
        assert!(matches!(hub.borrow_workset("p4", "bob", "Architecture", 501, 0), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(hub.create_workset("p4", "admin", "Architecture"), Err(WorkshareError::WorksetAlreadyExists(_))));
        assert!(matches!(hub.sync_delta("p4", "bob", 0, "empty", vec![], &BTreeMap::new(), 502), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(
            hub.sync_delta("p4", "bob", 99, "future base", vec![DeltaOp::Delete { id: "x".into() }], &BTreeMap::new(), 502),
            Err(WorkshareError::InvalidBaseRevision { base: 99, current: 0 })
        ));
        assert!(matches!(
            hub.sync_delta(
                "p4",
                "bob",
                0,
                "dup id",
                vec![DeltaOp::Delete { id: "x".into() }, DeltaOp::Delete { id: "x".into() }],
                &BTreeMap::new(),
                502
            ),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Bob borrows Architecture and creates wall-9
        hub.borrow_workset("p4", "bob", "Architecture", 505, 600).unwrap();
        let r1 = hub
            .sync_delta(
                "p4",
                "bob",
                0,
                "Add wall-9",
                vec![DeltaOp::Upsert {
                    id: "wall-9".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("height_m", json!(3.0))]),
                }],
                &BTreeMap::new(),
                510,
            )
            .unwrap();
        assert_eq!(r1.sha256.len(), 64);

        // P0 REGRESSION: Carol MUST NOT steal wall-9 by upserting it into unlocked Structure workset!
        let steal = hub.sync_delta(
            "p4",
            "carol",
            1,
            "Attempt lock bypass via workset move",
            vec![DeltaOp::Upsert {
                id: "wall-9".into(),
                category: "Wall".into(),
                workset: "Structure".into(),
                properties: props(&[("height_m", json!(99.0))]),
            }],
            &BTreeMap::new(),
            520,
        );
        assert!(
            matches!(steal, Err(WorkshareError::WorksetLocked { ref workset, ref owner, .. }) if workset == "Architecture" && owner == "bob")
        );

        // Bob releases Architecture; test KeepTheirs (no empty revision bump), MergeProperties on Delete error, ForceMine Delete
        hub.release_workset("p4", "bob", "Architecture", false).unwrap();
        let mut keep = BTreeMap::new();
        keep.insert("wall-9".to_string(), ConflictResolution::KeepTheirs);
        let noop = hub
            .sync_delta(
                "p4",
                "carol",
                0,
                "Keep theirs",
                vec![DeltaOp::Upsert {
                    id: "wall-9".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("height_m", json!(4.0))]),
                }],
                &keep,
                530,
            )
            .unwrap();
        assert_eq!(noop.new_revision, 1);
        assert_eq!(noop.applied_ops, 0);
        assert_eq!(noop.sha256, r1.sha256);

        let mut bad_merge = BTreeMap::new();
        bad_merge.insert("wall-9".to_string(), ConflictResolution::MergeProperties { merged_properties: BTreeMap::new() });
        assert!(matches!(
            hub.sync_delta("p4", "carol", 0, "bad merge on delete", vec![DeltaOp::Delete { id: "wall-9".into() }], &bad_merge, 531),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Publish S1, change category of wall-9 & add col-1, publish S2 (duplicate tag rejected), then delete wall-9 & publish S3
        hub.publish_snapshot("p4", "admin", "S1", "first", 540).unwrap();
        assert!(matches!(hub.publish_snapshot("p4", "admin", "S1", "dup", 541), Err(WorkshareError::SnapshotAlreadyExists(_))));

        let r2 = hub
            .sync_delta(
                "p4",
                "bob",
                1,
                "Change category",
                vec![DeltaOp::Upsert {
                    id: "wall-9".into(),
                    category: "CurtainWall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("height_m", json!(3.0))]),
                }],
                &BTreeMap::new(),
                545,
            )
            .unwrap();
        assert_ne!(r2.sha256, r1.sha256);
        hub.publish_snapshot("p4", "admin", "S2", "category changed", 550).unwrap();
        let d12 = hub.diff_snapshots("p4", "admin", "S1", "S2").unwrap();
        assert_eq!(d12.modified, vec!["wall-9"]);

        let mut force = BTreeMap::new();
        force.insert("wall-9".to_string(), ConflictResolution::ForceMine);
        hub.sync_delta("p4", "carol", 0, "Force delete wall-9", vec![DeltaOp::Delete { id: "wall-9".into() }], &force, 555).unwrap();
        hub.publish_snapshot("p4", "admin", "S3", "deleted", 560).unwrap();
        let d23 = hub.diff_snapshots("p4", "admin", "S2", "S3").unwrap();
        assert_eq!(d23.removed, vec!["wall-9"]);
    }

    #[test]
    fn auth_jwt_hs256_and_api_key_security() {
        use crate::auth::AuthConfig;
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        // Reject weak secret (< 32 bytes).
        assert!(matches!(AuthConfig::new(b"short-secret".to_vec()), Err(WorkshareError::InvalidInput(_))));

        let secret = b"revcraft-studio-super-secret-32-bytes-key!!".to_vec();
        let mut auth = AuthConfig::new(secret).unwrap();
        let mut scoped = BTreeSet::new();
        scoped.insert("proj-a".to_string());
        auth.register_api_key("rc_live_secret_api_key_0001", "bot-ci", Some(scoped), Some(2000)).unwrap();

        // Valid JWT round-trip + project scope check.
        let jwt = auth.issue_jwt("alice", 600, 1000, Some(vec!["proj-a".to_string()])).unwrap();
        let p = auth.verify_jwt(&jwt, 1200).unwrap();
        assert_eq!(p.user, "alice");
        assert!(p.check_project_scope("proj-a").is_ok());
        assert!(matches!(p.check_project_scope("proj-b"), Err(WorkshareError::Unauthorized { .. })));

        // Expired JWT rejected.
        assert!(matches!(auth.verify_jwt(&jwt, 1600), Err(WorkshareError::Unauthenticated(_))));

        // Forged alg:none JWT rejected.
        let none_hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(br#"{"sub":"admin","iss":"revcraft-cloud-workshare","iat":1000,"exp":9999}"#);
        let forged = format!("{none_hdr}.{claims}.");
        assert!(matches!(auth.verify_jwt(&forged, 1200), Err(WorkshareError::Unauthenticated(_))));

        // Valid API key works, expires at 2000, and stops working when revoked.
        let kp = auth.verify_api_key("rc_live_secret_api_key_0001", 1500).unwrap();
        assert_eq!(kp.user, "bot-ci");
        assert!(matches!(auth.verify_api_key("rc_live_secret_api_key_0001", 2000), Err(WorkshareError::Unauthenticated(_))));
        assert!(auth.revoke_api_key("rc_live_secret_api_key_0001"));
        assert!(matches!(auth.verify_api_key("rc_live_secret_api_key_0001", 1500), Err(WorkshareError::Unauthenticated(_))));
    }

    #[test]
    fn sqlite_wal_multi_connection_concurrent_sync_and_lock_isolation() {
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("workshare.sqlite3");
        let store = SqliteWorkshareStore::open(&db_path).unwrap();
        assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");

        store.create_project("tower-wal", "WAL Tower", "admin", &["Arch", "Struct", "MEP"], 1000).unwrap();
        store.set_member_role("tower-wal", "admin", "alice", Role::Editor, 1001).unwrap();
        store.set_member_role("tower-wal", "admin", "bob", Role::Editor, 1002).unwrap();
        store.set_member_role("tower-wal", "admin", "carol", Role::Editor, 1003).unwrap();

        // Spawn 3 concurrent threads opening independent SQLite connections to the same WAL DB.
        let workers = [("alice", "Arch", "wall-a"), ("bob", "Struct", "col-b"), ("carol", "MEP", "duct-c")];
        let mut handles = Vec::new();
        for (user, ws, elem_id) in workers {
            let p = db_path.clone();
            handles.push(std::thread::spawn(move || {
                let s = SqliteWorkshareStore::open(&p).unwrap();
                s.borrow_workset("tower-wal", user, ws, 1010, 300).unwrap();
                let op = DeltaOp::Upsert {
                    id: elem_id.to_string(),
                    category: "TestCat".to_string(),
                    workset: ws.to_string(),
                    properties: props(&[("owner", json!(user))]),
                };
                let empty_res = BTreeMap::new();
                s.sync_delta(crate::sqlite_store::SyncDeltaInput {
                    project_id: "tower-wal",
                    actor: user,
                    base_revision: 0,
                    ops: vec![op],
                    resolutions: &empty_res,
                    message: format!("{user} sync"),
                    now_s: 1020,
                })
                .unwrap();
                s.release_workset("tower-wal", user, ws, false, 1030).unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let (rev, elements) = store.read_live_model("tower-wal", "admin").unwrap();
        assert_eq!(rev, 3);
        assert_eq!(elements.len(), 3);
        assert!(elements.contains_key("wall-a"));
        assert!(elements.contains_key("col-b"));
        assert!(elements.contains_key("duct-c"));

        let events = store.list_audit_events("tower-wal", "admin", 50).unwrap();
        assert!(events.len() >= 13);
    }

    #[tokio::test]
    async fn http_and_websocket_sync_server_end_to_end() {
        use crate::auth::AuthConfig;
        use crate::server::{WorkshareEvent, WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;
        use futures_util::StreamExt as _;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("srv.sqlite3")).unwrap();
        let mut auth = AuthConfig::new(b"revcraft-server-test-secret-key-32-bytes!!".to_vec()).unwrap();
        auth.register_api_key("rc_test_editor_api_key_9999", "bob", None, None).unwrap();

        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let admin_jwt = auth.issue_jwt("admin", 3600, now_s, None).unwrap();

        let state = WorkshareServerState::new(store, auth);
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        async fn http_req(
            addr: std::net::SocketAddr,
            method: &str,
            path: &str,
            auth_header: Option<(&str, &str)>,
            body: Option<&str>,
        ) -> (u16, String) {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let body_bytes = body.unwrap_or("").as_bytes();
            let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
            if let Some((k, v)) = auth_header {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            if body.is_some() {
                req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body_bytes.len()));
            }
            req.push_str("\r\n");
            stream.write_all(req.as_bytes()).await.unwrap();
            if body.is_some() {
                stream.write_all(body_bytes).await.unwrap();
            }
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.unwrap();
            let text = String::from_utf8_lossy(&resp).into_owned();
            let status: u16 = text.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
            let body_out = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            (status, body_out)
        }

        // 1. Health check reports WAL mode.
        let (st, body) = http_req(addr, "GET", "/healthz", None, None).await;
        assert_eq!(st, 200);
        assert!(body.to_lowercase().contains("wal"));

        // 2. Unauthenticated request returns 401.
        let (st, _) = http_req(addr, "GET", "/v1/projects/p1/model", None, None).await;
        assert_eq!(st, 401);

        // 3. Create project with Admin JWT and add Bob as Editor.
        let bearer = format!("Bearer {admin_jwt}");
        let (st, _) = http_req(
            addr,
            "POST",
            "/v1/projects",
            Some(("Authorization", &bearer)),
            Some(r#"{"project_id":"p1","name":"Live Tower","initial_worksets":["Architecture"]}"#),
        )
        .await;
        assert_eq!(st, 201);

        let (st, _) =
            http_req(addr, "POST", "/v1/projects/p1/members", Some(("Authorization", &bearer)), Some(r#"{"user":"bob","role":"editor"}"#))
                .await;
        assert_eq!(st, 204);

        // 4. Connect real WebSocket client as Admin using JWT query token.
        let ws_url = format!("ws://{addr}/v1/projects/p1/ws?token={admin_jwt}");
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

        // 5. Bob authenticates via X-API-Key, borrows Architecture, and syncs a wall delta.
        let (st, _) = http_req(
            addr,
            "POST",
            "/v1/projects/p1/worksets/Architecture/borrow",
            Some(("X-API-Key", "rc_test_editor_api_key_9999")),
            Some(r#"{"lease_ttl_s":300}"#),
        )
        .await;
        assert_eq!(st, 200);

        let (st, _) = http_req(
            addr,
            "POST",
            "/v1/projects/p1/sync",
            Some(("X-API-Key", "rc_test_editor_api_key_9999")),
            Some(
                r#"{"base_revision":0,"message":"Add W1","ops":[{"op":"upsert","id":"w1","category":"Wall","workset":"Architecture","properties":{"h":3.2}}]}"#,
            ),
        )
        .await;
        assert_eq!(st, 200);

        // 6. Verify Admin's WebSocket receives both workset_borrowed and delta_synced events live!
        let msg1 = tokio::time::timeout(std::time::Duration::from_secs(3), ws_stream.next()).await.unwrap().unwrap().unwrap();
        let ev1: WorkshareEvent = serde_json::from_str(msg1.to_text().unwrap()).unwrap();
        assert_eq!(ev1.event_type, "workset_borrowed");
        assert_eq!(ev1.actor, "bob");

        let msg2 = tokio::time::timeout(std::time::Duration::from_secs(3), ws_stream.next()).await.unwrap().unwrap().unwrap();
        let ev2: WorkshareEvent = serde_json::from_str(msg2.to_text().unwrap()).unwrap();
        assert_eq!(ev2.event_type, "delta_synced");
        assert_eq!(ev2.revision, Some(1));

        // 7. Negative HTTP checks: 404 unknown project, 409 structured conflicts, 400 bad base_revision.
        let (st, _) = http_req(addr, "GET", "/v1/projects/missing/model", Some(("Authorization", &bearer)), None).await;
        assert_eq!(st, 404);

        let (st, body) = http_req(
            addr,
            "POST",
            "/v1/projects/p1/sync",
            Some(("X-API-Key", "rc_test_editor_api_key_9999")),
            Some(
                r#"{"base_revision":0,"message":"Stale edit W1","ops":[{"op":"upsert","id":"w1","category":"Wall","workset":"Architecture","properties":{"h":4.0}}]}"#,
            ),
        )
        .await;
        assert_eq!(st, 409);
        assert!(body.contains("\"conflicts\""), "expected structured conflicts array in 409 body: {body}");

        let (st, _) = http_req(
            addr,
            "POST",
            "/v1/projects/p1/sync",
            Some(("X-API-Key", "rc_test_editor_api_key_9999")),
            Some(r#"{"base_revision":99,"message":"Future rev","ops":[]}"#),
        )
        .await;
        assert_eq!(st, 400);

        // 8. Verify Viewer cannot access live model (403) or upgrade WebSocket.
        let (st, _) = http_req(
            addr,
            "POST",
            "/v1/projects/p1/members",
            Some(("Authorization", &bearer)),
            Some(r#"{"user":"viewer1","role":"viewer"}"#),
        )
        .await;
        assert_eq!(st, 204);
        let viewer_auth = AuthConfig::new(b"revcraft-server-test-secret-key-32-bytes!!".to_vec()).unwrap();
        let viewer_jwt = viewer_auth.issue_jwt("viewer1", 3600, now_s, None).unwrap();
        let viewer_bearer = format!("Bearer {viewer_jwt}");
        let (st, _) = http_req(addr, "GET", "/v1/projects/p1/model", Some(("Authorization", &viewer_bearer)), None).await;
        assert_eq!(st, 403);
        let ws_denied_url = format!("ws://{addr}/v1/projects/p1/ws?token={viewer_jwt}");
        assert!(tokio_tungstenite::connect_async(&ws_denied_url).await.is_err());

        server_task.abort();
    }

    #[test]
    fn snapshot_blob_store_atomic_integrity_and_tamper_rejection() {
        use crate::blob_store::SnapshotBlobStore;

        let dir = tempfile::tempdir().unwrap();
        let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p1", "Brooklyn HQ", "alice", 1000).unwrap();
        hub.borrow_workset("p1", "alice", "Architecture", 1001, 600).unwrap();
        hub.sync_delta(
            "p1",
            "alice",
            0,
            "Add core wall",
            vec![DeltaOp::Upsert {
                id: "w1".into(),
                category: "Wall".into(),
                workset: "Architecture".into(),
                properties: props(&[("h", json!(3.5))]),
            }],
            &BTreeMap::new(),
            1002,
        )
        .unwrap();
        let snap = hub.publish_snapshot("p1", "alice", "v1.0-CD", "CD milestone", 1003).unwrap();

        // Store and verify round-trip.
        let meta = blobs.put_snapshot(&snap).unwrap();
        assert_eq!(meta.blob_sha256.len(), 64);
        assert!(blobs.exists(&meta.blob_sha256).unwrap());
        let loaded = blobs.get_snapshot(&meta.blob_sha256).unwrap();
        assert_eq!(loaded, snap);

        // Path traversal and malformed digests must be rejected.
        assert!(matches!(blobs.get_bytes("../etc/passwd"), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(blobs.get_bytes(&"A".repeat(64)), Err(WorkshareError::InvalidInput(_))));

        // On-disk tampering must fail closed with Persistence integrity mismatch.
        let disk_path = blobs.blob_path(&meta.blob_sha256).unwrap();
        std::fs::write(&disk_path, b"{\"tampered\":true}").unwrap();
        assert!(matches!(blobs.get_bytes(&meta.blob_sha256), Err(WorkshareError::Persistence(_))));

        // Symlinked blob path must fail closed on Unix (O_NOFOLLOW).
        #[cfg(unix)]
        {
            let target = dir.path().join("decoy.json");
            std::fs::write(&target, b"{}").unwrap();
            let fake_hash = "b".repeat(64);
            let sym_path = blobs.blob_path(&fake_hash).unwrap();
            std::fs::create_dir_all(sym_path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&target, &sym_path).unwrap();
            assert!(matches!(blobs.get_bytes(&fake_hash), Err(WorkshareError::Persistence(_))));
        }

        // SQLite snapshot_blobs immutability: same digest succeeds idempotently, conflicting digest fails closed.
        let store = crate::sqlite_store::SqliteWorkshareStore::open(dir.path().join("imm.db")).unwrap();
        store.create_project("p1", "Brooklyn HQ", "alice", &[], 1000).unwrap();
        store.record_snapshot_blob("p1", "v1.0-CD", &meta.blob_sha256, meta.size_bytes, 1003).unwrap();
        store.record_snapshot_blob("p1", "v1.0-CD", &meta.blob_sha256, meta.size_bytes, 1004).unwrap();
        let other_hash = "c".repeat(64);
        assert!(matches!(store.record_snapshot_blob("p1", "v1.0-CD", &other_hash, 12, 1005), Err(WorkshareError::Persistence(_))));
    }

    #[tokio::test]
    async fn workshare_client_end_to_end_sync_ws_and_snapshot_blob_offload() {
        use crate::auth::AuthConfig;
        use crate::blob_store::SnapshotBlobStore;
        use crate::client::WorkshareClient;
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("p3.db")).unwrap();
        let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
        let auth = AuthConfig::new(b"revcraft-phase3-client-test-secret-32b!!".to_vec()).unwrap();
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let alice_jwt = auth.issue_jwt("alice", 3600, now_s, None).unwrap();
        let bob_jwt = auth.issue_jwt("bob", 3600, now_s, None).unwrap();

        let state = WorkshareServerState::with_blob_store(store, auth, blobs.clone());
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base_url = format!("http://{addr}");
        let alice = WorkshareClient::new(&base_url, &alice_jwt).unwrap();
        let bob = WorkshareClient::new(&base_url, &bob_jwt).unwrap();

        // 1. Healthz reports WAL + blob store enabled.
        let hz = alice.healthz().await.unwrap();
        assert_eq!(hz["status"], "ok");
        assert_eq!(hz["blob_store_enabled"], true);

        // 2. Project + member + workset setup via client.
        alice.create_project("p3", "Phase 3 Tower", &["Architecture", "MEP"]).await.unwrap();
        alice.set_member_role("p3", "bob", Role::Editor).await.unwrap();

        // 3. Subscribe Bob to WebSocket using Authorization: Bearer header.
        let mut ws = bob.subscribe_events("p3").await.unwrap();

        // 4. Alice borrows Architecture, syncs W1, and Bob receives live WS events.
        let lease = alice.borrow_workset("p3", "Architecture", 600).await.unwrap();
        assert_eq!(lease.owner, "alice");
        let ev1 = ws.next_event().await.unwrap().unwrap();
        assert_eq!(ev1.event_type, "workset_borrowed");

        let sync = alice
            .sync_delta(
                "p3",
                0,
                vec![DeltaOp::Upsert {
                    id: "w1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("h", json!(3.2)), ("fire_rating", json!("2HR"))]),
                }],
                BTreeMap::new(),
                "Add W1",
            )
            .await
            .unwrap();
        assert_eq!(sync.new_revision, 1);
        let ev2 = ws.next_event().await.unwrap().unwrap();
        assert_eq!(ev2.event_type, "delta_synced");
        assert_eq!(ev2.revision, Some(1));

        // 5. Bob tries to borrow Architecture -> typed WorkshareError::WorksetLocked.
        let lock_err = bob.borrow_workset("p3", "Architecture", 300).await.unwrap_err();
        assert!(matches!(lock_err, WorkshareError::WorksetLocked { ref owner, .. } if owner == "alice"));

        // 6. Publish snapshot -> offloaded to disk blob store -> client verifies SHA-256 on download.
        let published = alice.publish_snapshot("p3", "v1.0-IFC", "Issued for construction").await.unwrap();
        let (downloaded, blob_sha) = bob.get_snapshot_blob("p3", "v1.0-IFC").await.unwrap();
        assert_eq!(downloaded, published);
        assert_eq!(blob_sha.len(), 64);
        assert!(blobs.exists(&blob_sha).unwrap());

        // 7. Tamper with on-disk blob -> server fails closed (500 redacted), client gets Persistence error.
        std::fs::write(blobs.blob_path(&blob_sha).unwrap(), b"corrupted").unwrap();
        let tamper_err = bob.get_snapshot_blob("p3", "v1.0-IFC").await.unwrap_err();
        assert!(matches!(tamper_err, WorkshareError::Persistence(_)));

        // 8. Live model read via client + get_snapshot + create_workset with spaces/& + release_workset.
        let (rev, elements) = bob.get_live_model("p3").await.unwrap();
        assert_eq!(rev, 1);
        assert_eq!(elements.len(), 1);
        let fetched_snap = bob.get_snapshot("p3", "v1.0-IFC").await.unwrap();
        assert_eq!(fetched_snap, published);

        alice.create_workset("p3", "MEP & Ducts").await.unwrap();
        let mep_lease = bob.borrow_workset("p3", "MEP & Ducts", 600).await.unwrap();
        assert_eq!(mep_lease.owner, "bob");
        // Admin force-releases Bob's workset lease.
        alice.release_workset("p3", "MEP & Ducts", true).await.unwrap();
        // Alice releases Architecture normally so Bob can borrow and trigger a real SyncConflict on W1.
        alice.release_workset("p3", "Architecture", false).await.unwrap();
        bob.borrow_workset("p3", "Architecture", 600).await.unwrap();
        let conflict_err = bob
            .sync_delta(
                "p3",
                0,
                vec![DeltaOp::Upsert {
                    id: "w1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("h", json!(4.0))]),
                }],
                BTreeMap::new(),
                "Stale edit W1",
            )
            .await
            .unwrap_err();
        assert!(matches!(conflict_err, WorkshareError::Conflicts(ref cs) if cs.len() == 1 && cs[0].element_id == "w1"));

        // Resolve conflict explicitly with MergeProperties and verify revision advances to 2.
        let mut resolutions = BTreeMap::new();
        resolutions.insert(
            "w1".to_string(),
            ConflictResolution::MergeProperties { merged_properties: props(&[("h", json!(4.0)), ("fire_rating", json!("2HR"))]) },
        );
        let merged = bob
            .sync_delta(
                "p3",
                0,
                vec![DeltaOp::Upsert {
                    id: "w1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("h", json!(4.0))]),
                }],
                resolutions,
                "Resolved W1",
            )
            .await
            .unwrap();
        assert_eq!(merged.new_revision, 2);

        // 9. Exact typed HTTP & WebSocket error mapping + URL validation (IPv6, path/query rejection).
        assert!(matches!(alice.create_project("p3", "Dup", &[]).await, Err(WorkshareError::ProjectAlreadyExists(_))));
        assert!(matches!(alice.create_workset("p3", "MEP & Ducts").await, Err(WorkshareError::WorksetAlreadyExists(_))));
        assert!(matches!(alice.publish_snapshot("p3", "v1.0-IFC", "dup").await, Err(WorkshareError::SnapshotAlreadyExists(_))));
        assert!(matches!(alice.get_live_model("no-such-proj").await, Err(WorkshareError::ProjectNotFound(_))));
        assert!(matches!(alice.borrow_workset("p3", "NoSuchWS", 60).await, Err(WorkshareError::WorksetNotFound(_))));
        assert!(matches!(alice.get_snapshot("p3", "no-such-tag").await, Err(WorkshareError::SnapshotNotFound(_))));
        assert!(matches!(
            bob.sync_delta("p3", 99, vec![DeltaOp::Delete { id: "w1".into() }], BTreeMap::new(), "Future base",).await,
            Err(WorkshareError::InvalidBaseRevision { base: 99, current: 2 })
        ));

        let bad_client = WorkshareClient::new(&base_url, "invalid.jwt.token").unwrap();
        assert!(matches!(bad_client.get_live_model("p3").await, Err(WorkshareError::Unauthenticated(_))));
        assert!(matches!(bad_client.subscribe_events("p3").await, Err(WorkshareError::Unauthenticated(_))));

        // Base URL validation: IPv6 literal accepted, path/query rejected.
        assert!(WorkshareClient::new("http://[::1]:8790", &alice_jwt).is_ok());
        assert!(matches!(WorkshareClient::new("http://127.0.0.1:8790/api", &alice_jwt), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(WorkshareClient::new("http://127.0.0.1:8790?x=1", &alice_jwt), Err(WorkshareError::InvalidInput(_))));

        let _ = ws.close().await;
        server_task.abort();
    }

    #[test]
    fn phase4_borrow_requests_relinquish_delta_packets_and_forward_rollback() {
        use crate::phase4::BorrowRequestStatus;

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p4", "Tower Coordination", "alice", 1_000).unwrap();
        hub.set_member_role("p4", "alice", "bob", Role::Editor).unwrap();
        hub.set_member_role("p4", "alice", "carol", Role::Editor).unwrap();
        hub.set_member_role("p4", "alice", "dave", Role::Viewer).unwrap();

        // Requesting unleased workset fails (borrow directly).
        assert!(matches!(
            hub.request_workset_borrow("p4", "bob", "Architecture", 300, "Need it", 1_001),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Alice borrows Architecture & Structure.
        hub.borrow_workset("p4", "alice", "Architecture", 1_010, 600).unwrap();
        hub.borrow_workset("p4", "alice", "Structure", 1_010, 600).unwrap();

        // Bob requests Architecture; duplicate pending rejected; non-owner Carol cannot grant.
        let br1 = hub.request_workset_borrow("p4", "bob", "Architecture", 400, "Need wall edits", 1_020).unwrap();
        assert_eq!(br1.status, BorrowRequestStatus::Pending);
        assert_eq!(br1.owner_at_request, "alice");
        assert!(matches!(hub.request_workset_borrow("p4", "bob", "Architecture", 400, "Again", 1_021), Err(WorkshareError::Conflict(_))));
        assert!(matches!(hub.resolve_borrow_request("p4", "carol", &br1.id, true, None, 1_022), Err(WorkshareError::Unauthorized { .. })));

        // Alice grants br1 -> lease atomically transfers to bob.
        let (granted, lease) = hub.resolve_borrow_request("p4", "alice", &br1.id, true, Some("All yours".into()), 1_030).unwrap();
        assert_eq!(granted.status, BorrowRequestStatus::Granted);
        let lease = lease.expect("lease transferred");
        assert_eq!(lease.owner, "bob");
        assert_eq!(lease.expires_at_s, 1_430);

        // Carol requests Architecture from Bob, then cancels her own request.
        let br2 = hub.request_workset_borrow("p4", "carol", "Architecture", 120, "Quick tweak", 1_035).unwrap();
        let (cancelled, no_lease) = hub.resolve_borrow_request("p4", "carol", &br2.id, false, Some("Never mind".into()), 1_036).unwrap();
        assert_eq!(cancelled.status, BorrowRequestStatus::Cancelled);
        assert!(no_lease.is_none());

        // Security check: if requester is downgraded to Viewer before grant, grant fails closed.
        let br3 = hub.request_workset_borrow("p4", "carol", "Structure", 120, "Beam edits", 1_040).unwrap();
        hub.set_member_role("p4", "alice", "carol", Role::Viewer).unwrap();
        assert!(matches!(hub.resolve_borrow_request("p4", "alice", &br3.id, true, None, 1_041), Err(WorkshareError::Unauthorized { .. })));

        // Sync 3 revisions so we can test delta packet compaction and forward rollback.
        let r1 = hub
            .sync_delta(
                "p4",
                "bob",
                0,
                "Add W1 and W2",
                vec![
                    DeltaOp::Upsert {
                        id: "w1".into(),
                        category: "Wall".into(),
                        workset: "Architecture".into(),
                        properties: props(&[("h", json!(3.0))]),
                    },
                    DeltaOp::Upsert {
                        id: "w2".into(),
                        category: "Wall".into(),
                        workset: "Architecture".into(),
                        properties: props(&[("h", json!(3.0))]),
                    },
                ],
                &BTreeMap::new(),
                1_050,
            )
            .unwrap();
        assert_eq!(r1.new_revision, 1);

        let r2 = hub
            .sync_delta(
                "p4",
                "bob",
                1,
                "Update W1, delete W2",
                vec![
                    DeltaOp::Upsert {
                        id: "w1".into(),
                        category: "Wall".into(),
                        workset: "Architecture".into(),
                        properties: props(&[("h", json!(4.2))]),
                    },
                    DeltaOp::Delete { id: "w2".into() },
                ],
                &BTreeMap::new(),
                1_060,
            )
            .unwrap();
        assert_eq!(r2.new_revision, 2);

        // Delta sync packet from rev 0 -> 2 compacts W1 to final Upsert (h=4.2) and W2 to Delete.
        let pkt = hub.pull_delta_since("p4", "alice", 0).unwrap();
        assert_eq!(pkt.from_revision, 0);
        assert_eq!(pkt.to_revision, 2);
        assert_eq!(pkt.revisions.len(), 2);
        assert_eq!(pkt.compacted_ops.len(), 2);
        assert_eq!(pkt.changed_worksets, vec!["Architecture".to_string()]);
        assert_eq!(pkt.model_sha256, r2.sha256);

        // Reconstruct rev 1 and verify SHA-256 matches r1.sha256 exactly.
        let (rev1_elems, rev1_sha) = hub.reconstruct_model_at_revision("p4", "alice", 1).unwrap();
        assert_eq!(rev1_elems.len(), 2);
        assert_eq!(rev1_sha, r1.sha256);

        // Restore to rev 1 is blocked while Bob holds an active Architecture lease.
        assert!(matches!(
            hub.restore_revision("p4", "alice", 1, "Revert accidental delete", 1_070),
            Err(WorkshareError::WorksetLocked { .. })
        ));

        // Bob relinquishes all his worksets; Alice can now perform forward rollback to rev 1 -> creates rev 3.
        let rel = hub.relinquish_all_mine("p4", "bob").unwrap();
        assert_eq!(rel, vec!["Architecture".to_string()]);
        let r3 = hub.restore_revision("p4", "alice", 1, "Revert accidental delete", 1_075).unwrap();
        assert_eq!(r3.new_revision, 3);
        assert_eq!(r3.applied_ops, 2);
        let (live_rev, live_elems) = hub.read_live_model("p4", "alice").unwrap();
        assert_eq!(live_rev, 3);
        assert_eq!(r3.sha256, compute_elements_sha256(live_elems).unwrap());
        assert_eq!(live_elems.len(), rev1_elems.len());
        for (id, orig) in &rev1_elems {
            let restored = &live_elems[id];
            assert_eq!(restored.category, orig.category);
            assert_eq!(restored.workset, orig.workset);
            assert_eq!(restored.properties, orig.properties);
        }
    }

    #[test]
    fn phase4_bcf_issues_3d_aabb_clash_detection_and_design_packages() {
        use crate::phase4::{
            ClashCheckInput, CreateIssueInput, IssueKind, IssuePriority, IssueStatus, IssueViewpoint, SharePackageInput,
            TransitionIssueInput,
        };

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p4c", "Hospital MEP", "admin", 2_000).unwrap();
        hub.set_member_role("p4c", "admin", "mep_eng", Role::Editor).unwrap();
        hub.set_member_role("p4c", "admin", "reviewer", Role::Reviewer).unwrap();
        hub.set_member_role("p4c", "admin", "viewer", Role::Viewer).unwrap();

        // Sync clashing structural beam (Structure) and supply duct (MEP), plus non-clashing wall (Architecture).
        hub.sync_delta(
            "p4c",
            "mep_eng",
            0,
            "Add structural beam, MEP duct, and arch wall",
            vec![
                DeltaOp::Upsert {
                    id: "beam-1".into(),
                    category: "StructuralFraming".into(),
                    workset: "Structure".into(),
                    properties: props(&[("bbox_min", json!([0.0, 0.0, 3.0])), ("bbox_max", json!([6.0, 0.4, 3.6]))]),
                },
                DeltaOp::Upsert {
                    id: "duct-1".into(),
                    category: "Duct".into(),
                    workset: "MEP".into(),
                    properties: props(&[("bbox_min", json!([2.0, -0.5, 3.2])), ("bbox_max", json!([2.6, 1.5, 3.5]))]),
                },
                DeltaOp::Upsert {
                    id: "wall-1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("bbox_min", json!([10.0, 10.0, 0.0])), ("bbox_max", json!([15.0, 10.2, 3.0]))]),
                },
            ],
            &BTreeMap::new(),
            2_010,
        )
        .unwrap();

        // Automated 3D AABB clash check detects beam-1 vs duct-1 and auto-creates 1 issue with viewpoint.
        let clash_in = ClashCheckInput {
            workset_a: Some("Structure".into()),
            workset_b: Some("MEP".into()),
            tolerance_m: 0.0,
            auto_create_issues: true,
        };
        let clashes = hub.run_clash_check("p4c", "reviewer", &clash_in, 2_020).unwrap();
        assert_eq!(clashes.len(), 1);
        assert_eq!(clashes[0].element_a, "beam-1");
        assert_eq!(clashes[0].element_b, "duct-1");
        assert!((clashes[0].overlap_volume_m3 - (0.6 * 0.4 * 0.3)).abs() < 1e-9);
        let clash_issue_id = clashes[0].issue_id.clone().expect("clash issue created");

        // Re-running clash check deduplicates against the open clash issue (no duplicate created).
        let clashes_again = hub.run_clash_check("p4c", "reviewer", &clash_in, 2_025).unwrap();
        assert_eq!(clashes_again[0].issue_id.as_deref(), Some(clash_issue_id.as_str()));
        assert_eq!(hub.list_issues("p4c", "reviewer", None).unwrap().len(), 1);

        // Reviewer can create manual BCF issue with viewpoint; Viewer is blocked.
        let manual_input = CreateIssueInput {
            title: "Verify fire damper clearance".into(),
            description: "Check rated shaft penetration".into(),
            kind: IssueKind::Rfi,
            priority: IssuePriority::Medium,
            assignee: Some("mep_eng".into()),
            due_date: Some("2026-12-31".into()),
            element_ids: vec!["duct-1".into()],
            viewpoint: Some(IssueViewpoint {
                camera_position_m: [5.0, -2.0, 4.0],
                camera_target_m: [2.3, 0.2, 3.35],
                camera_up: [0.0, 0.0, 1.0],
                section_box_min_m: Some([0.0, -1.0, 2.0]),
                section_box_max_m: Some([4.0, 2.0, 4.5]),
            }),
        };
        assert!(matches!(hub.create_issue("p4c", "viewer", manual_input.clone(), 2_030), Err(WorkshareError::Unauthorized { .. })));
        let rfi = hub.create_issue("p4c", "reviewer", manual_input, 2_030).unwrap();
        let cmt = hub.add_issue_comment("p4c", "mep_eng", &rfi.id, "Lowering duct by 450mm", 2_035).unwrap();
        assert_eq!(cmt.author, "mep_eng");

        // Valid transitions: Open -> InProgress -> Resolved -> Closed -> Open; Closed -> Resolved rejected.
        hub.transition_issue(
            "p4c",
            "mep_eng",
            &rfi.id,
            TransitionIssueInput { status: IssueStatus::InProgress, assignee: None, note: None },
            2_040,
        )
        .unwrap();
        hub.transition_issue(
            "p4c",
            "mep_eng",
            &rfi.id,
            TransitionIssueInput { status: IssueStatus::Resolved, assignee: None, note: Some("Fixed".into()) },
            2_045,
        )
        .unwrap();
        hub.transition_issue(
            "p4c",
            "reviewer",
            &rfi.id,
            TransitionIssueInput { status: IssueStatus::Closed, assignee: None, note: None },
            2_050,
        )
        .unwrap();
        assert!(matches!(
            hub.transition_issue(
                "p4c",
                "mep_eng",
                &rfi.id,
                TransitionIssueInput { status: IssueStatus::Resolved, assignee: None, note: None },
                2_055,
            ),
            Err(WorkshareError::Conflict(_))
        ));

        // Adversarial validation checks: bad date, NaN viewpoint, invalid clash tolerance.
        let mut bad = CreateIssueInput {
            title: "Bad date".into(),
            description: String::new(),
            kind: IssueKind::Design,
            priority: IssuePriority::Low,
            assignee: None,
            due_date: Some("2026-02-30".into()),
            element_ids: Vec::new(),
            viewpoint: None,
        };
        assert!(matches!(hub.create_issue("p4c", "reviewer", bad.clone(), 2_060), Err(WorkshareError::InvalidInput(_))));
        bad.due_date = None;
        bad.viewpoint = Some(IssueViewpoint {
            camera_position_m: [f64::NAN, 0.0, 0.0],
            camera_target_m: [1.0, 0.0, 0.0],
            camera_up: [0.0, 0.0, 1.0],
            section_box_min_m: None,
            section_box_max_m: None,
        });
        assert!(matches!(hub.create_issue("p4c", "reviewer", bad, 2_060), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(
            hub.run_clash_check(
                "p4c",
                "reviewer",
                &ClashCheckInput { workset_a: None, workset_b: None, tolerance_m: -0.1, auto_create_issues: false },
                2_060,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Design Collaboration Packages: Admin shares from snapshot, Editor consumes, Viewer can list, duplicate rejected.
        let snap = hub.publish_snapshot("p4c", "admin", "DD-75", "Coordination freeze", 2_070).unwrap();
        let pkg = hub
            .share_design_package(
                "p4c",
                "admin",
                SharePackageInput {
                    name: "MEP Package 01".into(),
                    snapshot_tag: "DD-75".into(),
                    worksets: vec!["MEP".into()],
                    notes: "Ready for arch link".into(),
                },
                2_075,
            )
            .unwrap();
        assert_eq!(pkg.snapshot_sha256, snap.sha256);
        assert!(matches!(hub.consume_design_package("p4c", "viewer", &pkg.id, "Try", 2_080), Err(WorkshareError::Unauthorized { .. })));
        let consumed = hub.consume_design_package("p4c", "mep_eng", &pkg.id, "Linked into arch host", 2_080).unwrap();
        assert_eq!(consumed.consumptions.len(), 1);
        assert!(matches!(hub.consume_design_package("p4c", "mep_eng", &pkg.id, "Duplicate", 2_081), Err(WorkshareError::Conflict(_))));
        assert_eq!(hub.list_design_packages("p4c", "viewer").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn phase4_http_ws_and_client_end_to_end() {
        use crate::auth::AuthConfig;
        use crate::client::WorkshareClient;
        use crate::phase4::{BorrowRequestStatus, CreateIssueInput, IssueKind, IssuePriority, IssueStatus};
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("p4_e2e.sqlite")).unwrap();
        let auth = AuthConfig::new("phase4-super-secret-jwt-key-minimum-32-bytes!!").unwrap();
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let alice_jwt = auth.issue_jwt("alice", 3600, now_s, None).unwrap();
        let bob_jwt = auth.issue_jwt("bob", 3600, now_s, None).unwrap();
        let rev_jwt = auth.issue_jwt("reviewer", 3600, now_s, None).unwrap();

        let state = WorkshareServerState::new(store, auth);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, build_router(state)).await.unwrap();
        });
        let base_url = format!("http://{addr}");

        let alice = WorkshareClient::new(&base_url, &alice_jwt).unwrap();
        let bob = WorkshareClient::new(&base_url, &bob_jwt).unwrap();
        let reviewer = WorkshareClient::new(&base_url, &rev_jwt).unwrap();

        alice.create_project("p4http", "Clinic BIM", &[]).await.unwrap();
        alice.set_member_role("p4http", "bob", Role::Editor).await.unwrap();
        alice.set_member_role("p4http", "reviewer", Role::Reviewer).await.unwrap();

        let mut ws = reviewer.subscribe_events("p4http").await.unwrap();

        // Borrow -> Request -> Grant over HTTP + verify WS event stream.
        alice.borrow_workset("p4http", "Architecture", 600).await.unwrap();
        let _ = ws.next_event().await.unwrap().unwrap(); // workset_borrowed

        let br = bob.request_workset_borrow("p4http", "Architecture", 300, "Need curtain wall").await.unwrap();
        assert_eq!(br.status, BorrowRequestStatus::Pending);
        let ev_req = ws.next_event().await.unwrap().unwrap();
        assert_eq!(ev_req.event_type, "borrow_request_created");
        assert_eq!(alice.list_borrow_requests("p4http", true).await.unwrap().len(), 1);

        let (resolved, lease) = alice.resolve_borrow_request("p4http", &br.id, true, Some("Granted")).await.unwrap();
        assert_eq!(resolved.status, BorrowRequestStatus::Granted);
        assert_eq!(lease.unwrap().owner, "bob");
        let ev_res = ws.next_event().await.unwrap().unwrap();
        assert_eq!(ev_res.event_type, "borrow_request_resolved");

        // Sync clashing elements, pull delta, run clash check, create/comment/transition issue, publish & share/consume package, relinquish & restore.
        let s1 = bob
            .sync_delta(
                "p4http",
                0,
                vec![
                    DeltaOp::Upsert {
                        id: "col-1".into(),
                        category: "StructuralColumn".into(),
                        workset: "Structure".into(),
                        properties: props(&[("bbox_min", json!([1.0, 1.0, 0.0])), ("bbox_max", json!([1.5, 1.5, 4.0]))]),
                    },
                    DeltaOp::Upsert {
                        id: "pipe-1".into(),
                        category: "Pipe".into(),
                        workset: "MEP".into(),
                        properties: props(&[("bbox_min", json!([1.2, 0.0, 2.5])), ("bbox_max", json!([1.4, 3.0, 2.7]))]),
                    },
                ],
                BTreeMap::new(),
                "Place column and pipe",
            )
            .await
            .unwrap();
        assert_eq!(s1.new_revision, 1);

        let delta = reviewer.pull_delta_since("p4http", 0).await.unwrap();
        assert_eq!(delta.to_revision, 1);
        assert_eq!(delta.compacted_ops.len(), 2);
        assert_eq!(reviewer.list_revisions("p4http", Some(0), 10).await.unwrap().len(), 1);

        let clashes = reviewer.run_clash_check("p4http", Some("Structure"), Some("MEP"), 0.0, true).await.unwrap();
        assert_eq!(clashes.len(), 1);
        assert!(clashes[0].issue_id.is_some());

        let issue = reviewer
            .create_issue(
                "p4http",
                &CreateIssueInput {
                    title: "Reroute pipe around column".into(),
                    description: "Offset +300mm X".into(),
                    kind: IssueKind::Clash,
                    priority: IssuePriority::Critical,
                    assignee: Some("bob".into()),
                    due_date: Some("2026-12-30".into()),
                    element_ids: vec!["col-1".into(), "pipe-1".into()],
                    viewpoint: None,
                },
            )
            .await
            .unwrap();
        let _ = bob.add_issue_comment("p4http", &issue.id, "On it").await.unwrap();
        let closed = bob.transition_issue("p4http", &issue.id, IssueStatus::Resolved, None, Some("Rerouted")).await.unwrap();
        assert_eq!(closed.status, IssueStatus::Resolved);
        assert_eq!(reviewer.list_issues("p4http", Some(IssueStatus::Resolved)).await.unwrap().len(), 1);

        alice.publish_snapshot("p4http", "CD-50", "50% CD").await.unwrap();
        let pkg = alice.share_design_package("p4http", "Struct+MEP CD-50", "CD-50", &["Structure", "MEP"], "Coordinated").await.unwrap();
        let consumed = bob.consume_design_package("p4http", &pkg.id, "Consumed").await.unwrap();
        assert_eq!(consumed.consumptions.len(), 1);
        assert_eq!(reviewer.list_design_packages("p4http").await.unwrap().len(), 1);

        let relinquished = bob.relinquish_all_mine("p4http").await.unwrap();
        assert_eq!(relinquished, vec!["Architecture".to_string()]);
        let restored = alice.restore_revision("p4http", 0, "Reset sandbox").await.unwrap();
        assert_eq!(restored.new_revision, 2);

        // Verify typed 403 / 404 / 409 error decoding on Phase 4 endpoints.
        assert!(matches!(bob.restore_revision("p4http", 99, "Non-admin").await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(bob.consume_design_package("p4http", &pkg.id, "Dup").await, Err(WorkshareError::Conflict(_))));
        assert!(matches!(bob.add_issue_comment("p4http", "ISS-9999", "Missing").await, Err(WorkshareError::NotFound(_))));

        let _ = ws.close().await;
        server_task.abort();
    }

    #[test]
    fn phase4_round1_invariants_rbac_replay_and_sqlite_restart() {
        use crate::phase4::{BorrowRequestStatus, ClashCheckInput, CreateIssueInput, IssueKind, IssuePriority, SharePackageInput};
        use crate::sqlite_store::SqliteWorkshareStore;

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p4inv", "Tower", "admin", 1_000).unwrap();
        hub.set_member_role("p4inv", "admin", "editor", Role::Editor).unwrap();
        hub.set_member_role("p4inv", "admin", "reviewer", Role::Reviewer).unwrap();
        hub.set_member_role("p4inv", "admin", "viewer", Role::Viewer).unwrap();

        // Rev 1: add w1 (Architecture) and w2 (Architecture).
        hub.sync_delta(
            "p4inv",
            "editor",
            0,
            "Init walls",
            vec![
                DeltaOp::Upsert {
                    id: "w1".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("h", json!(3.0))]),
                },
                DeltaOp::Upsert {
                    id: "w2".into(),
                    category: "Wall".into(),
                    workset: "Architecture".into(),
                    properties: props(&[("h", json!(3.0))]),
                },
            ],
            &BTreeMap::new(),
            1_010,
        )
        .unwrap();

        // Rev 2: delete pre-existing w2 (leave w1 unchanged).
        hub.sync_delta("p4inv", "editor", 1, "Delete w2", vec![DeltaOp::Delete { id: "w2".into() }], &BTreeMap::new(), 1_020).unwrap();
        // pull_delta_since(1) MUST include "Architecture" in changed_worksets for pre-existing delete.
        let del_pkt = hub.pull_delta_since("p4inv", "editor", 1).unwrap();
        assert_eq!(del_pkt.changed_worksets, vec!["Architecture".to_string()]);

        // Rev 3: move w1 across worksets (Architecture -> Structure).
        hub.sync_delta(
            "p4inv",
            "editor",
            2,
            "Move w1 to Structure",
            vec![DeltaOp::Upsert {
                id: "w1".into(),
                category: "Wall".into(),
                workset: "Structure".into(),
                properties: props(&[("h", json!(3.0))]),
            }],
            &BTreeMap::new(),
            1_030,
        )
        .unwrap();
        let move_pkt = hub.pull_delta_since("p4inv", "editor", 2).unwrap();
        assert_eq!(move_pkt.changed_worksets, vec!["Architecture".to_string(), "Structure".to_string()]);

        // RBAC ordering: Editor/Reviewer/Viewer MUST receive Unauthorized on restore_revision even
        // when target_revision is out of range (never leaking InvalidBaseRevision).
        for user in ["editor", "reviewer", "viewer"] {
            assert!(matches!(hub.restore_revision("p4inv", user, 999, "Unauthorized", 1_035), Err(WorkshareError::Unauthorized { .. })));
        }

        // Rev 4: Admin restores Rev 2 (w1 unchanged in rev 2 vs rev 1, wait: rev 2 had w1 in Architecture).
        // Let's restore Rev 1 (w1 in Architecture, w2 restored) -> rev 4, then Rev 5 adds w3, then
        // restore Rev 4 -> rev 6 where w1 and w2 are UNCHANGED!
        let r4 = hub.restore_revision("p4inv", "admin", 1, "Restore rev 1", 1_040).unwrap();
        assert_eq!(r4.new_revision, 4);
        let (_, r4_sha) = hub.reconstruct_model_at_revision("p4inv", "admin", 4).unwrap();
        assert_eq!(r4_sha, r4.sha256);

        hub.sync_delta(
            "p4inv",
            "editor",
            4,
            "Add temp w3",
            vec![DeltaOp::Upsert {
                id: "w3".into(),
                category: "Wall".into(),
                workset: "Architecture".into(),
                properties: props(&[("h", json!(2.5))]),
            }],
            &BTreeMap::new(),
            1_050,
        )
        .unwrap();
        // Rev 6 restores Rev 4: w3 deleted, w1 & w2 unchanged -> SHA-256 replay MUST pass!
        let r6 = hub.restore_revision("p4inv", "admin", 4, "Drop w3", 1_060).unwrap();
        assert_eq!(r6.new_revision, 6);
        let (r6_elems, r6_sha) = hub.reconstruct_model_at_revision("p4inv", "admin", 6).unwrap();
        assert_eq!(r6_sha, r6.sha256);
        assert_eq!(r6_elems.len(), 2);

        // Out-of-range reconstruction returns InvalidBaseRevision.
        assert!(matches!(
            hub.reconstruct_model_at_revision("p4inv", "admin", 99),
            Err(WorkshareError::InvalidBaseRevision { base: 99, current: 6 })
        ));

        // Tampering with historical RevisionEntry.sha256 fails closed with Persistence error.
        let mut tampered_proj = hub.export_project("p4inv").unwrap().clone();
        tampered_proj.history.iter_mut().find(|r| r.revision == 1).unwrap().sha256 =
            "0000000000000000000000000000000000000000000000000000000000000000".to_string();
        let mut tampered_hub = CentralHub::new_in_memory();
        tampered_hub.import_project(tampered_proj);
        assert!(matches!(tampered_hub.reconstruct_model_at_revision("p4inv", "admin", 1), Err(WorkshareError::Persistence(_))));

        // Stale borrow request auto-cancellation on lease release + Conflict on grant when expired +
        // demoted requester self-cancel.
        hub.borrow_workset("p4inv", "admin", "Architecture", 1_100, 100).unwrap();
        let br1 = hub.request_workset_borrow("p4inv", "editor", "Architecture", 60, "Need it", 1_110).unwrap();
        // If lease expires (now_s = 1_250), Admin cannot grant because there is no active lease to transfer.
        assert!(matches!(hub.resolve_borrow_request("p4inv", "admin", &br1.id, true, None, 1_250), Err(WorkshareError::Conflict(_))));
        // Demoted requester can still self-cancel their own pending request.
        hub.set_member_role("p4inv", "admin", "editor", Role::Reviewer).unwrap();
        let (cancelled, lease) = hub.resolve_borrow_request("p4inv", "editor", &br1.id, false, Some("Never mind".into()), 1_260).unwrap();
        assert_eq!(cancelled.status, BorrowRequestStatus::Cancelled);
        assert!(lease.is_none());
        hub.set_member_role("p4inv", "admin", "editor", Role::Editor).unwrap();

        // Releasing a workset auto-cancels pending borrow requests on that workset.
        hub.borrow_workset("p4inv", "admin", "Architecture", 1_300, 100).unwrap();
        let br2 = hub.request_workset_borrow("p4inv", "editor", "Architecture", 60, "Need again", 1_310).unwrap();
        hub.release_workset("p4inv", "admin", "Architecture", false).unwrap();
        let all_reqs = hub.list_borrow_requests("p4inv", "admin", false).unwrap();
        assert_eq!(all_reqs.iter().find(|r| r.id == br2.id).unwrap().status, BorrowRequestStatus::Cancelled);

        // Positive clash tolerance (clearance) + symmetric overlap + Windows \r\n text + malformed AABB skipped.
        hub.sync_delta(
            "p4inv",
            "editor",
            6,
            "Add near-miss boxes and malformed box",
            vec![
                DeltaOp::Upsert {
                    id: "b1".into(),
                    category: "Beam".into(),
                    workset: "Structure".into(),
                    properties: props(&[("bbox_min", json!([0.0, 0.0, 0.0])), ("bbox_max", json!([1.0, 1.0, 1.0]))]),
                },
                DeltaOp::Upsert {
                    id: "d1".into(),
                    category: "Duct".into(),
                    workset: "MEP".into(),
                    properties: props(&[("bbox_min", json!([1.1, 0.0, 0.0])), ("bbox_max", json!([2.0, 1.0, 1.0]))]),
                },
                DeltaOp::Upsert {
                    id: "bad".into(),
                    category: "Pipe".into(),
                    workset: "MEP".into(),
                    properties: props(&[("bbox_min", json!([5.0, 5.0, 5.0])), ("bbox_max", json!([1.0, 1.0, 1.0]))]),
                },
            ],
            &BTreeMap::new(),
            1_320,
        )
        .unwrap();
        // Zero tolerance -> 0 clashes (0.1 m gap).
        let zero_tol = hub
            .run_clash_check(
                "p4inv",
                "reviewer",
                &ClashCheckInput {
                    workset_a: Some("Structure".into()),
                    workset_b: Some("MEP".into()),
                    tolerance_m: 0.0,
                    auto_create_issues: false,
                },
                1_325,
            )
            .unwrap();
        assert!(zero_tol.is_empty());
        // 0.2 m clearance tolerance -> 1 symmetric clash centered at x = 1.05.
        let pos_tol = hub
            .run_clash_check(
                "p4inv",
                "reviewer",
                &ClashCheckInput {
                    workset_a: Some("Structure".into()),
                    workset_b: Some("MEP".into()),
                    tolerance_m: 0.2,
                    auto_create_issues: false,
                },
                1_326,
            )
            .unwrap();
        assert_eq!(pos_tol.len(), 1);
        assert!((pos_tol[0].centroid_m[0] - 1.05).abs() < 1e-6);

        // Windows CRLF in issue description is accepted and normalized.
        let crlf_issue = hub
            .create_issue(
                "p4inv",
                "reviewer",
                CreateIssueInput {
                    title: "CRLF check".into(),
                    description: "Line 1\r\nLine 2".into(),
                    kind: IssueKind::Rfi,
                    priority: IssuePriority::Low,
                    assignee: None,
                    due_date: None,
                    element_ids: vec![],
                    viewpoint: None,
                },
                1_330,
            )
            .unwrap();
        assert_eq!(crlf_issue.description, "Line 1\nLine 2");

        // SQLite persistence across drop + reopen (Phase 4 entities + monotonic next_seq).
        let dir = std::env::temp_dir().join(format!("revcraft_p4_restart_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("workshare.db");
        {
            let store = SqliteWorkshareStore::open(&db_path).unwrap();
            store.create_project("psq", "SQLite Restart", "admin", &[], 2_000).unwrap();
            store.set_member_role("psq", "admin", "bob", Role::Editor, 2_001).unwrap();
            store.borrow_workset("psq", "admin", "Architecture", 2_002, 600).unwrap();
            let _ = store.request_workset_borrow("psq", "bob", "Architecture", 300, "Pls".into(), 2_003).unwrap();
            let _ = store
                .create_issue(
                    "psq",
                    "admin",
                    CreateIssueInput {
                        title: "Persisted issue".into(),
                        description: "Survives restart".into(),
                        kind: IssueKind::Design,
                        priority: IssuePriority::Medium,
                        assignee: None,
                        due_date: None,
                        element_ids: vec![],
                        viewpoint: None,
                    },
                    2_004,
                )
                .unwrap();
            store.publish_snapshot("psq", "admin", "S1", "Snap 1", 2_005).unwrap();
            let _ = store
                .share_design_package(
                    "psq",
                    "admin",
                    SharePackageInput {
                        name: "Pkg1".into(),
                        snapshot_tag: "S1".into(),
                        worksets: vec!["Architecture".into()],
                        notes: "".into(),
                    },
                    2_006,
                )
                .unwrap();
        }
        // Reopen fresh SQLite connection and verify all Phase 4 records + monotonic IDs.
        {
            let store = SqliteWorkshareStore::open(&db_path).unwrap();
            assert_eq!(store.list_borrow_requests("psq", "admin", false).unwrap().len(), 1);
            let issues = store.list_issues("psq", "admin", None).unwrap();
            assert_eq!(issues.len(), 1);
            assert_eq!(store.list_design_packages("psq", "admin").unwrap().len(), 1);
            let next_issue = store
                .create_issue(
                    "psq",
                    "admin",
                    CreateIssueInput {
                        title: "Second issue".into(),
                        description: "No ID collision".into(),
                        kind: IssueKind::Design,
                        priority: IssuePriority::Low,
                        assignee: None,
                        due_date: None,
                        element_ids: vec![],
                        viewpoint: None,
                    },
                    2_010,
                )
                .unwrap();
            assert_ne!(next_issue.id, issues[0].id);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase5_artifacts_linked_models_audit_chain_and_webhooks_unit_and_adversarial() {
        use crate::phase5::{
            ArtifactKind, AttachArtifactInput, CreateWebhookInput, LinkModelInput, sign_webhook_payload, validate_artifact_bytes,
            validate_webhook_url, verify_webhook_signature,
        };

        // 1. Magic-byte validation (valid + adversarial mismatch + empty).
        let rvt_bytes = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0x00, 0x01];
        let ifc_bytes = b"ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";
        let bcf_bytes = b"PK\x03\x04dummy-bcf-zip";
        let pdf_bytes = b"%PDF-1.7\n%EOF\n";
        let bimc_bytes = b"{\"schema\":\"bimcraft-v1\"}";
        assert!(validate_artifact_bytes(ArtifactKind::Rvt, &rvt_bytes).is_ok());
        assert!(validate_artifact_bytes(ArtifactKind::Rfa, &rvt_bytes).is_ok());
        assert!(validate_artifact_bytes(ArtifactKind::Ifc, ifc_bytes).is_ok());
        assert!(validate_artifact_bytes(ArtifactKind::Bcf, bcf_bytes).is_ok());
        assert!(validate_artifact_bytes(ArtifactKind::Pdf, pdf_bytes).is_ok());
        assert!(validate_artifact_bytes(ArtifactKind::Bimc, bimc_bytes).is_ok());
        assert!(matches!(validate_artifact_bytes(ArtifactKind::Rvt, b"NOT_OLE2"), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(validate_artifact_bytes(ArtifactKind::Pdf, b"<html>"), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(validate_artifact_bytes(ArtifactKind::Ifc, b"hello"), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(validate_artifact_bytes(ArtifactKind::Bcf, b"notzip"), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(validate_artifact_bytes(ArtifactKind::Bimc, b""), Err(WorkshareError::InvalidInput(_))));

        // 2. Setup two projects (arch host + mep source) and verify artifacts, RBAC, and Viewer visibility.
        let mut hub = CentralHub::new_in_memory();
        hub.create_project("arch", "Arch Tower", "admin", 100).unwrap();
        hub.create_project("mep", "MEP Systems", "admin", 100).unwrap();
        hub.set_member_role("arch", "admin", "editor", Role::Editor).unwrap();
        hub.set_member_role("arch", "admin", "viewer", Role::Viewer).unwrap();
        hub.set_member_role("mep", "admin", "editor", Role::Editor).unwrap();

        // Populate arch element at [0,0,0]..[4,4,3] and publish S1.
        hub.borrow_workset("arch", "editor", "Architecture", 102, 600).unwrap();
        let mut arch_props = BTreeMap::new();
        arch_props.insert("bbox_min".into(), serde_json::json!([0.0, 0.0, 0.0]));
        arch_props.insert("bbox_max".into(), serde_json::json!([4.0, 4.0, 3.0]));
        hub.sync_delta(
            "arch",
            "editor",
            0,
            "Add arch wall",
            vec![DeltaOp::Upsert { id: "W-1".into(), workset: "Architecture".into(), category: "Walls".into(), properties: arch_props }],
            &BTreeMap::new(),
            103,
        )
        .unwrap();
        hub.publish_snapshot("arch", "admin", "S1", "Arch DD", 104).unwrap();

        // Attach unpublished artifact + published-snapshot artifact; Viewer sees only published one.
        let sha_a = crate::blob_store::sha256_hex(&rvt_bytes);
        let sha_b = crate::blob_store::sha256_hex(ifc_bytes);
        // Reject path traversal filename.
        assert!(matches!(
            hub.attach_artifact(
                "arch",
                "editor",
                AttachArtifactInput { name: "../evil.rvt".into(), kind: ArtifactKind::Rvt, snapshot_tag: None, package_id: None },
                sha_a.clone(),
                rvt_bytes.len(),
                105,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        // Reject Viewer attaching artifact.
        assert!(matches!(
            hub.attach_artifact(
                "arch",
                "viewer",
                AttachArtifactInput { name: "x.rvt".into(), kind: ArtifactKind::Rvt, snapshot_tag: Some("S1".into()), package_id: None },
                sha_a.clone(),
                rvt_bytes.len(),
                105,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        let art_live = hub
            .attach_artifact(
                "arch",
                "editor",
                AttachArtifactInput { name: "wip.rvt".into(), kind: ArtifactKind::Rvt, snapshot_tag: None, package_id: None },
                sha_a,
                rvt_bytes.len(),
                106,
            )
            .unwrap();
        let art_pub = hub
            .attach_artifact(
                "arch",
                "editor",
                AttachArtifactInput { name: "dd.ifc".into(), kind: ArtifactKind::Ifc, snapshot_tag: Some("S1".into()), package_id: None },
                sha_b,
                ifc_bytes.len(),
                107,
            )
            .unwrap();
        assert_eq!(hub.list_artifacts("arch", "editor", None).unwrap().len(), 2);
        let viewer_list = hub.list_artifacts("arch", "viewer", None).unwrap();
        assert_eq!(viewer_list.len(), 1);
        assert_eq!(viewer_list[0].id, art_pub.id);
        assert!(matches!(hub.get_artifact("arch", "viewer", &art_live.id), Err(WorkshareError::Unauthorized { .. })));

        // 3. Cross-project linked models + 3D rotated/translated federated clash check.
        // Put MEP duct at [0,0,0]..[1,1,1] in local MEP coords; after +90 deg Z rotation + [2,2,1] offset,
        // it sits at [1,2,1]..[2,3,2], which intersects arch wall W-1 [0,0,0]..[4,4,3]!
        hub.borrow_workset("mep", "editor", "MEP", 108, 600).unwrap();
        let mut mep_props = BTreeMap::new();
        mep_props.insert("bbox_min".into(), serde_json::json!([0.0, 0.0, 0.0]));
        mep_props.insert("bbox_max".into(), serde_json::json!([1.0, 1.0, 1.0]));
        hub.sync_delta(
            "mep",
            "editor",
            0,
            "Add MEP duct",
            vec![DeltaOp::Upsert { id: "D-1".into(), workset: "MEP".into(), category: "Ducts".into(), properties: mep_props }],
            &BTreeMap::new(),
            109,
        )
        .unwrap();
        hub.publish_snapshot("mep", "admin", "MEP-1", "MEP Base", 110).unwrap();

        // Self-link rejected.
        assert!(matches!(
            hub.link_model(
                "arch",
                "editor",
                LinkModelInput {
                    source_project_id: "arch".into(),
                    source_snapshot_tag: "S1".into(),
                    discipline: "Arch".into(),
                    offset_m: [0.0, 0.0, 0.0],
                    rotation_deg: 0.0,
                },
                111,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        // Non-member of source project rejected.
        hub.set_member_role("arch", "admin", "arch_only", Role::Editor).unwrap();
        assert!(matches!(
            hub.link_model(
                "arch",
                "arch_only",
                LinkModelInput {
                    source_project_id: "mep".into(),
                    source_snapshot_tag: "MEP-1".into(),
                    discipline: "MEP".into(),
                    offset_m: [0.0, 0.0, 0.0],
                    rotation_deg: 0.0,
                },
                112,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        let link = hub
            .link_model(
                "arch",
                "editor",
                LinkModelInput {
                    source_project_id: "mep".into(),
                    source_snapshot_tag: "MEP-1".into(),
                    discipline: "MEP".into(),
                    offset_m: [2.0, 2.0, 1.0],
                    rotation_deg: 90.0,
                },
                113,
            )
            .unwrap();
        let clashes = hub.run_federated_clash_check("arch", "editor", &link.id, Some("Architecture"), 0.0).unwrap();
        assert_eq!(clashes.len(), 1);
        assert_eq!(clashes[0].element_a, "W-1");
        assert_eq!(clashes[0].element_b, "link:mep:D-1");
        assert!((clashes[0].overlap_volume_m3 - 1.0).abs() < 1e-6);

        // Publish MEP-2 moved far away ([50,50,0]..[51,51,1]), sync link, verify 0 clashes.
        let mut mep_far = BTreeMap::new();
        mep_far.insert("bbox_min".into(), serde_json::json!([50.0, 50.0, 0.0]));
        mep_far.insert("bbox_max".into(), serde_json::json!([51.0, 51.0, 1.0]));
        hub.sync_delta(
            "mep",
            "editor",
            1,
            "Move duct",
            vec![DeltaOp::Upsert { id: "D-1".into(), workset: "MEP".into(), category: "Ducts".into(), properties: mep_far }],
            &BTreeMap::new(),
            114,
        )
        .unwrap();
        hub.publish_snapshot("mep", "admin", "MEP-2", "MEP Shifted", 115).unwrap();
        let synced = hub.sync_linked_model("arch", "editor", &link.id, "MEP-2", 116).unwrap();
        assert_eq!(synced.source_snapshot_tag, "MEP-2");
        assert!(hub.run_federated_clash_check("arch", "editor", &link.id, None, 0.0).unwrap().is_empty());

        // 4. SSRF-safe webhook URL validation, Admin-only RBAC, and HMAC-SHA256 signing.
        assert!(validate_webhook_url("https://hooks.example.com/bim", false).is_ok());
        assert!(validate_webhook_url("http://127.0.0.1:9000/hook", false).is_err());
        assert!(validate_webhook_url("http://127.0.0.1:9000/hook", true).is_ok());
        assert!(validate_webhook_url("https://169.254.169.254/latest/meta-data", false).is_err());
        assert!(validate_webhook_url("https://10.0.0.5/hook", false).is_err());
        assert!(validate_webhook_url("https://192.168.1.10/hook", false).is_err());
        assert!(validate_webhook_url("https://user:pass@hooks.example.com/hook", false).is_err());
        assert!(validate_webhook_url("https://service.internal/hook", false).is_err());
        // Trailing-dot, non-canonical IPv4, IPv6 transition, backslash, and invalid port SSRF blocks.
        assert!(validate_webhook_url("https://127.0.0.1./hook", false).is_err());
        assert!(validate_webhook_url("https://169.254.169.254./latest", false).is_err());
        assert!(validate_webhook_url("https://localhost./hook", false).is_err());
        assert!(validate_webhook_url("https://0177.0.0.1/hook", false).is_err());
        assert!(validate_webhook_url("https://0x7f.0.0.1/hook", false).is_err());
        assert!(validate_webhook_url("https://127.1/hook", false).is_err());
        assert!(validate_webhook_url("https://[::127.0.0.1]/hook", false).is_err());
        assert!(validate_webhook_url("https://[64:ff9b::127.0.0.1]/hook", false).is_err());
        assert!(validate_webhook_url("https://[2002:7f00:1::]/hook", false).is_err());
        assert!(validate_webhook_url("https://0.1.2.3/hook", false).is_err());
        assert!(validate_webhook_url("https://192.0.0.1/hook", false).is_err());
        assert!(validate_webhook_url("https://198.18.0.1/hook", false).is_err());
        assert!(validate_webhook_url("https://hooks.example.com:99999/hook", false).is_err());
        assert!(validate_webhook_url("https://hooks.example.com\\@127.0.0.1/hook", false).is_err());

        // Link offset bounds / NaN validation.
        assert!(
            hub.link_model(
                "arch",
                "editor",
                LinkModelInput {
                    source_project_id: "mep".into(),
                    source_snapshot_tag: "MEP-2".into(),
                    discipline: "MEP-Bad".into(),
                    offset_m: [f64::NAN, 0.0, 0.0],
                    rotation_deg: 0.0,
                },
                116,
            )
            .is_err()
        );
        assert!(
            hub.link_model(
                "arch",
                "editor",
                LinkModelInput {
                    source_project_id: "mep".into(),
                    source_snapshot_tag: "MEP-2".into(),
                    discipline: "MEP-Far".into(),
                    offset_m: [2.0e7, 0.0, 0.0],
                    rotation_deg: 0.0,
                },
                116,
            )
            .is_err()
        );

        let webhook_secret = "whsec_super_secret_signing_key_32_bytes";
        // Editor cannot create webhook (Admin only).
        assert!(matches!(
            hub.create_webhook(
                "arch",
                "editor",
                CreateWebhookInput {
                    url: "https://hooks.example.com/bim".into(),
                    events: vec!["publish_snapshot".into()],
                    secret: webhook_secret.into(),
                    allow_loopback_http: false,
                },
                117,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        let wh = hub
            .create_webhook(
                "arch",
                "admin",
                CreateWebhookInput {
                    url: "https://hooks.example.com/bim".into(),
                    events: vec!["publish_snapshot".into(), "artifact_attached".into()],
                    secret: webhook_secret.into(),
                    allow_loopback_http: false,
                },
                118,
            )
            .unwrap();
        assert_eq!(wh.secret_sha256, crate::blob_store::sha256_hex(webhook_secret.as_bytes()));
        let sig = sign_webhook_payload(webhook_secret, 1_700_000_000, b"{\"event\":\"publish_snapshot\"}");
        assert!(verify_webhook_signature(webhook_secret, &sig, b"{\"event\":\"publish_snapshot\"}", 1_700_000_010, 300));
        assert!(!verify_webhook_signature(webhook_secret, &sig, b"{\"event\":\"tampered\"}", 1_700_000_010, 300));
        assert!(!verify_webhook_signature("wrong-secret-at-least-16-chars", &sig, b"{\"event\":\"publish_snapshot\"}", 1_700_000_010, 300));
        assert!(!verify_webhook_signature(webhook_secret, &sig, b"{\"event\":\"publish_snapshot\"}", 1_700_000_999, 300));

        // 5. Tamper-evident SHA-256 hash-chained audit log verification, recent-tail listing & tamper detection.
        let report = hub.verify_audit_chain("arch", "admin").unwrap();
        assert!(report.valid);
        assert!(report.entry_count >= 5);
        assert!(!report.head_hash.is_empty());

        let tail = hub.list_audit_chain("arch", "admin", 2).unwrap();
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq, (report.entry_count - 1) as u64);
        assert_eq!(tail[1].seq, report.entry_count as u64);

        // Fail-closed federated clash check when source snapshot SHA-256 diverges from linked SHA-256.
        let mut mep_tampered = hub.export_project("mep").unwrap().clone();
        mep_tampered.snapshots.get_mut("MEP-2").unwrap().sha256 = "0".repeat(64);
        hub.import_project(mep_tampered);
        assert!(matches!(hub.run_federated_clash_check("arch", "editor", &link.id, None, 0.0), Err(WorkshareError::Persistence(_))));

        // Tamper one entry directly and verify fail-closed detection.
        let mut proj = hub.export_project("arch").unwrap().clone();
        proj.audit_chain[1].detail = "TAMPERED".into();
        hub.import_project(proj);
        let bad_report = hub.verify_audit_chain("arch", "admin").unwrap();
        assert!(!bad_report.valid);
        assert_eq!(bad_report.first_broken_seq, Some(2));
    }

    #[tokio::test]
    async fn phase5_http_client_artifacts_links_audit_chain_and_webhooks_e2e() {
        use crate::auth::AuthConfig;
        use crate::blob_store::SnapshotBlobStore;
        use crate::client::WorkshareClient;
        use crate::phase5::{ArtifactKind, CreateWebhookInput, LinkModelInput};
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("workshare.db");
        let blob_dir = dir.path().join("blobs");
        let store = SqliteWorkshareStore::open(&db_path).unwrap();
        let blobs = SnapshotBlobStore::open(&blob_dir).unwrap();
        let auth = AuthConfig::new("phase5-e2e-jwt-secret-32-bytes-ok!").unwrap();

        let state = WorkshareServerState::with_blob_store(store, auth.clone(), blobs);
        let router = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let admin_tok = auth.issue_jwt("admin", 3600, now, None).unwrap();
        let viewer_tok = auth.issue_jwt("viewer", 3600, now, None).unwrap();
        let base_url = format!("http://{addr}");
        let admin = WorkshareClient::new(&base_url, &admin_tok).unwrap();
        let viewer = WorkshareClient::new(&base_url, &viewer_tok).unwrap();

        // Create two projects, add elements, publish snapshots.
        admin.create_project("p5-arch", "Arch", &["Architecture"]).await.unwrap();
        admin.create_project("p5-mep", "MEP", &["MEP"]).await.unwrap();
        admin.set_member_role("p5-arch", "viewer", Role::Viewer).await.unwrap();

        admin.borrow_workset("p5-arch", "Architecture", 600).await.unwrap();
        let mut p_arch = BTreeMap::new();
        p_arch.insert("bbox_min".into(), serde_json::json!([0.0, 0.0, 0.0]));
        p_arch.insert("bbox_max".into(), serde_json::json!([3.0, 3.0, 3.0]));
        admin
            .sync_delta(
                "p5-arch",
                0,
                vec![DeltaOp::Upsert { id: "W-1".into(), workset: "Architecture".into(), category: "Walls".into(), properties: p_arch }],
                BTreeMap::new(),
                "Wall",
            )
            .await
            .unwrap();
        admin.publish_snapshot("p5-arch", "R1", "Arch R1").await.unwrap();

        admin.borrow_workset("p5-mep", "MEP", 600).await.unwrap();
        let mut p_mep = BTreeMap::new();
        p_mep.insert("bbox_min".into(), serde_json::json!([1.0, 1.0, 1.0]));
        p_mep.insert("bbox_max".into(), serde_json::json!([2.0, 2.0, 2.0]));
        admin
            .sync_delta(
                "p5-mep",
                0,
                vec![DeltaOp::Upsert { id: "P-1".into(), workset: "MEP".into(), category: "Pipes".into(), properties: p_mep }],
                BTreeMap::new(),
                "Pipe",
            )
            .await
            .unwrap();
        admin.publish_snapshot("p5-mep", "M1", "MEP M1").await.unwrap();

        // Artifact upload + download + Viewer RBAC rejection on upload.
        let rvt_payload = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0xDE, 0xAD, 0xBE, 0xEF];
        assert!(matches!(
            viewer.attach_artifact("p5-arch", "nope.rvt", ArtifactKind::Rvt, &rvt_payload, Some("R1"), None).await,
            Err(WorkshareError::Unauthorized { .. })
        ));
        let art = admin.attach_artifact("p5-arch", "tower-r1.rvt", ArtifactKind::Rvt, &rvt_payload, Some("R1"), None).await.unwrap();
        assert_eq!(admin.list_artifacts("p5-arch", Some("R1")).await.unwrap().len(), 1);
        let downloaded = viewer.download_artifact("p5-arch", &art.id).await.unwrap();
        assert_eq!(downloaded, rvt_payload);

        // > 4 MiB artifact upload + download over HTTP proves per-route 46 MiB body cap works.
        let mut large_rvt = vec![0u8; 5 * 1024 * 1024];
        large_rvt[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        let large_art = admin.attach_artifact("p5-arch", "tower-large.rvt", ArtifactKind::Rvt, &large_rvt, Some("R1"), None).await.unwrap();
        let large_dl = viewer.download_artifact("p5-arch", &large_art.id).await.unwrap();
        assert_eq!(large_dl.len(), large_rvt.len());

        // Project-scoped token (only p5-arch) must be rejected on cross-project link/sync/federated clash.
        let scoped_tok = auth.issue_jwt("admin", 3600, now, Some(vec!["p5-arch".to_string()])).unwrap();
        let scoped_client = WorkshareClient::new(&base_url, &scoped_tok).unwrap();
        assert!(matches!(
            scoped_client
                .link_model(
                    "p5-arch",
                    &LinkModelInput {
                        source_project_id: "p5-mep".into(),
                        source_snapshot_tag: "M1".into(),
                        discipline: "MEP-Scoped".into(),
                        offset_m: [0.0, 0.0, 0.0],
                        rotation_deg: 0.0,
                    },
                )
                .await,
            Err(WorkshareError::Unauthorized { .. })
        ));

        // Link MEP model and run federated clash check.
        let link = admin
            .link_model(
                "p5-arch",
                &LinkModelInput {
                    source_project_id: "p5-mep".into(),
                    source_snapshot_tag: "M1".into(),
                    discipline: "MEP".into(),
                    offset_m: [0.0, 0.0, 0.0],
                    rotation_deg: 0.0,
                },
            )
            .await
            .unwrap();
        assert_eq!(admin.list_linked_models("p5-arch").await.unwrap().len(), 1);
        assert!(matches!(scoped_client.sync_linked_model("p5-arch", &link.id, "M1").await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(
            scoped_client.run_federated_clash_check("p5-arch", &link.id, Some("Architecture"), 0.0).await,
            Err(WorkshareError::Unauthorized { .. })
        ));
        let clashes = admin.run_federated_clash_check("p5-arch", &link.id, Some("Architecture"), 0.0).await.unwrap();
        assert_eq!(clashes.len(), 1);

        // Webhook CRUD (keep one webhook active to test SQLite persistence across reopen).
        let wh = admin
            .create_webhook(
                "p5-arch",
                &CreateWebhookInput {
                    url: "https://hooks.example.com/revcraft".into(),
                    events: vec!["artifact_attached".into()],
                    secret: "whsec_http_e2e_signing_secret_32_bytes".into(),
                    allow_loopback_http: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(admin.list_webhooks("p5-arch").await.unwrap().len(), 1);

        // Audit chain verification over HTTP (2 artifacts + 1 link + 1 webhook = 4 entries).
        let report = admin.verify_audit_chain("p5-arch").await.unwrap();
        assert!(report.valid);
        assert_eq!(report.entry_count, 4);
        assert!(!admin.list_audit_chain("p5-arch", 20).await.unwrap().is_empty());

        srv.abort();

        // SQLite drop + reopen persistence verification for Phase 5 state.
        let reopened = SqliteWorkshareStore::open(&db_path).unwrap();
        assert_eq!(reopened.list_artifacts("p5-arch", "admin", Some("R1")).unwrap().len(), 2);
        assert_eq!(reopened.list_linked_models("p5-arch", "admin").unwrap().len(), 1);
        assert_eq!(reopened.list_webhooks("p5-arch", "admin").unwrap().len(), 1);
        let reopened_report = reopened.verify_audit_chain("p5-arch", "admin").unwrap();
        assert!(reopened_report.valid);
        assert_eq!(reopened_report.entry_count, report.entry_count);
        assert_eq!(reopened_report.head_hash, report.head_hash);

        // Verify unlink & webhook delete still succeed after reopen.
        reopened.unlink_model("p5-arch", "admin", &link.id, now + 10).unwrap();
        assert!(reopened.list_linked_models("p5-arch", "admin").unwrap().is_empty());
        reopened.delete_webhook("p5-arch", "admin", &wh.id, now + 11).unwrap();
        assert!(reopened.list_webhooks("p5-arch", "admin").unwrap().is_empty());
    }

    #[test]
    fn phase6_iso19650_submittal_lifecycle_rbac_and_audit_chain() {
        use crate::phase6::{CdeState, CreateSubmittalInput, ReviewSubmittalInput, SubmittalReviewDecision};

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p6-iso", "ISO 19650 Tower", "admin", 1_000).unwrap();
        hub.set_member_role("p6-iso", "admin", "editor", Role::Editor).unwrap();
        hub.set_member_role("p6-iso", "admin", "rev1", Role::Reviewer).unwrap();
        hub.set_member_role("p6-iso", "admin", "rev2", Role::Reviewer).unwrap();
        hub.set_member_role("p6-iso", "admin", "viewer", Role::Viewer).unwrap();

        // Viewer cannot be named as a required approver.
        assert!(matches!(
            hub.create_submittal(
                "p6-iso",
                "editor",
                CreateSubmittalInput {
                    title: "Bad Approver".into(),
                    description: "".into(),
                    discipline: "Architecture".into(),
                    suitability_code: "S3".into(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["viewer".into()],
                    submit_for_review: false,
                },
                1_001
            ),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Invalid suitability code ("Z9") and Viewer create_submittal must be rejected.
        assert!(matches!(
            hub.create_submittal(
                "p6-iso",
                "editor",
                CreateSubmittalInput {
                    title: "Bad Suitability".into(),
                    description: "".into(),
                    discipline: "Architecture".into(),
                    suitability_code: "Z9".into(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["rev1".into()],
                    submit_for_review: false,
                },
                1_001
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.create_submittal(
                "p6-iso",
                "viewer",
                CreateSubmittalInput {
                    title: "Viewer Cannot Create".into(),
                    description: "".into(),
                    discipline: "Architecture".into(),
                    suitability_code: "S3".into(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["rev1".into()],
                    submit_for_review: false,
                },
                1_001
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));

        // Create valid WIP submittal requiring rev1 + rev2 approval.
        let sub = hub
            .create_submittal(
                "p6-iso",
                "editor",
                CreateSubmittalInput {
                    title: "DD-50 Architecture Package".into(),
                    description: "Level 1-10 floor plans & curtain wall".into(),
                    discipline: "Architecture".into(),
                    suitability_code: "S3".into(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["rev1".into(), "rev2".into()],
                    submit_for_review: false,
                },
                1_002,
            )
            .unwrap();
        assert_eq!(sub.cde_state, CdeState::Wip);
        assert!(hub.list_submittals("p6-iso", "viewer", None).unwrap().is_empty());

        // State-skip WIP -> Published and Viewer submit_submittal_for_review must fail.
        assert!(matches!(hub.publish_submittal("p6-iso", "admin", &sub.id, 1_002), Err(WorkshareError::Conflict(_))));
        assert!(matches!(hub.submit_submittal_for_review("p6-iso", "viewer", &sub.id, 1_002), Err(WorkshareError::Unauthorized { .. })));

        // Move WIP -> Shared for review.
        let shared = hub.submit_submittal_for_review("p6-iso", "editor", &sub.id, 1_003).unwrap();
        assert_eq!(shared.cde_state, CdeState::Shared);
        assert!(hub.list_submittals("p6-iso", "viewer", None).unwrap().is_empty());
        // State-skip Shared -> Archived must fail.
        assert!(matches!(hub.archive_submittal("p6-iso", "admin", &sub.id, 1_003), Err(WorkshareError::Conflict(_))));

        // Non-designated user cannot review.
        assert!(matches!(
            hub.review_submittal(
                "p6-iso",
                "editor",
                &sub.id,
                ReviewSubmittalInput { decision: SubmittalReviewDecision::Approved, comment: "self".into() },
                1_004
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));

        // rev1 rejects -> returns to WIP.
        let rejected = hub
            .review_submittal(
                "p6-iso",
                "rev1",
                &sub.id,
                ReviewSubmittalInput { decision: SubmittalReviewDecision::Rejected, comment: "Fix stair egress".into() },
                1_005,
            )
            .unwrap();
        assert_eq!(rejected.cde_state, CdeState::Wip);

        // Resubmit WIP -> Shared; rev1 approves, rev2 hasn't yet -> Admin publish must fail.
        hub.submit_submittal_for_review("p6-iso", "editor", &sub.id, 1_006).unwrap();
        hub.review_submittal(
            "p6-iso",
            "rev1",
            &sub.id,
            ReviewSubmittalInput { decision: SubmittalReviewDecision::Approved, comment: "LGTM".into() },
            1_007,
        )
        .unwrap();
        assert!(matches!(hub.publish_submittal("p6-iso", "admin", &sub.id, 1_008), Err(WorkshareError::Conflict(_))));

        // rev2 approves with comments -> 100% approved -> Admin publishes.
        hub.review_submittal(
            "p6-iso",
            "rev2",
            &sub.id,
            ReviewSubmittalInput { decision: SubmittalReviewDecision::ApprovedWithComments, comment: "Minor tag note".into() },
            1_009,
        )
        .unwrap();
        // Non-Admin (Editor & Viewer) cannot publish even once 100% approved.
        assert!(matches!(hub.publish_submittal("p6-iso", "editor", &sub.id, 1_010), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.publish_submittal("p6-iso", "viewer", &sub.id, 1_010), Err(WorkshareError::Unauthorized { .. })));

        let published = hub.publish_submittal("p6-iso", "admin", &sub.id, 1_010).unwrap();
        assert_eq!(published.cde_state, CdeState::Published);
        assert_eq!(published.suitability_code, "A1");
        assert_eq!(hub.list_submittals("p6-iso", "viewer", None).unwrap().len(), 1);

        // Non-Admin (Editor & Viewer) cannot archive published submittal.
        assert!(matches!(hub.archive_submittal("p6-iso", "editor", &sub.id, 1_011), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.archive_submittal("p6-iso", "viewer", &sub.id, 1_011), Err(WorkshareError::Unauthorized { .. })));

        // Archive published submittal; Viewer still sees Archived record.
        let archived = hub.archive_submittal("p6-iso", "admin", &sub.id, 1_011).unwrap();
        assert_eq!(archived.cde_state, CdeState::Archived);
        assert_eq!(hub.list_submittals("p6-iso", "viewer", Some(CdeState::Archived)).unwrap().len(), 1);

        let audit = hub.verify_audit_chain("p6-iso", "admin").unwrap();
        assert!(audit.valid);
        assert!(audit.entry_count >= 7);
    }

    #[test]
    fn phase6_bcfzip_roundtrip_and_duplicate_skip() {
        use crate::phase4::{CreateIssueInput, IssueKind, IssuePriority, IssueViewpoint};

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p6-src", "Source BIM", "admin", 2_000).unwrap();
        hub.create_project("p6-dst", "Target BIM", "admin", 2_000).unwrap();

        let i1 = hub
            .create_issue(
                "p6-src",
                "admin",
                CreateIssueInput {
                    title: "Duct vs Beam Clash at Grid B4".into(),
                    description: "Supply duct intersects W18x35 girder & flange".into(),
                    kind: IssueKind::Clash,
                    priority: IssuePriority::High,
                    assignee: Some("admin".into()),
                    due_date: Some("2026-12-31".into()),
                    element_ids: vec!["duct-1".into(), "beam-1".into()],
                    viewpoint: Some(IssueViewpoint {
                        camera_position_m: [12.5, -4.0, 3.2],
                        camera_target_m: [12.5, -3.0, 3.2],
                        camera_up: [0.0, 0.0, 1.0],
                        section_box_min_m: Some([10.0, -6.0, 2.0]),
                        section_box_max_m: Some([15.0, -2.0, 4.5]),
                    }),
                },
                2_001,
            )
            .unwrap();
        hub.add_issue_comment("p6-src", "admin", &i1.id, "Lower duct by 150mm", 2_002).unwrap();

        hub.create_issue(
            "p6-src",
            "admin",
            CreateIssueInput {
                title: "Verify fire rating at stairwell".into(),
                description: "Confirm 2-hr UL assembly".into(),
                kind: IssueKind::Safety,
                priority: IssuePriority::Critical,
                assignee: None,
                due_date: None,
                element_ids: vec![],
                viewpoint: None,
            },
            2_003,
        )
        .unwrap();

        let bcf_bytes = hub.export_bcfzip("p6-src", "admin", None).unwrap();
        assert!(bcf_bytes.starts_with(b"PK\x03\x04"));

        let report1 = hub.import_bcfzip("p6-dst", "admin", &bcf_bytes, 2_010).unwrap();
        assert_eq!(report1.imported_count, 2);
        assert_eq!(report1.skipped_duplicate_count, 0);

        let dst_issues = hub.list_issues("p6-dst", "admin", None).unwrap();
        assert_eq!(dst_issues.len(), 2);
        let clash_issue = dst_issues.iter().find(|i| i.kind == IssueKind::Clash).unwrap();
        assert_eq!(clash_issue.title, "Duct vs Beam Clash at Grid B4");
        assert!(clash_issue.description.contains("girder & flange"));
        let vp = clash_issue.viewpoint.as_ref().expect("3D viewpoint preserved");
        assert!((vp.camera_position_m[0] - 12.5).abs() < 1e-6);

        // Re-importing the exact same .bcfzip skips duplicates cleanly.
        let report2 = hub.import_bcfzip("p6-dst", "admin", &bcf_bytes, 2_020).unwrap();
        assert_eq!(report2.imported_count, 0);
        assert_eq!(report2.skipped_duplicate_count, 2);
    }

    #[test]
    fn phase6_bcfzip_adversarial_zip_bomb_traversal_crc_and_xxe() {
        use crate::bcf_zip::{read_zip_hardened, write_zip_stored};
        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write;

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p6-sec", "Security BIM", "admin", 3_000).unwrap();

        // 1. Path traversal entry (`../evil/markup.bcf`)
        let bad_path_zip = write_zip_stored(&[("../evil/markup.bcf".to_string(), b"<Markup/>".to_vec())]).unwrap();
        assert!(matches!(read_zip_hardened(&bad_path_zip), Err(WorkshareError::InvalidInput(_))));

        // 2. CRC-32 corruption
        let mut crc_zip = write_zip_stored(&[("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec())]).unwrap();
        if let Some(pos) = crc_zip.windows(3).position(|w| w == b"2.1") {
            crc_zip[pos] = b'9';
        }
        assert!(matches!(read_zip_hardened(&crc_zip), Err(WorkshareError::InvalidInput(_))));

        // 3. XXE / DOCTYPE injection inside markup.bcf
        let xxe_xml = b"<?xml version=\"1.0\"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><Markup><Topic Guid=\"t1\"><Title>&xxe;</Title></Topic></Markup>";
        let xxe_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec()),
            ("t1/markup.bcf".to_string(), xxe_xml.to_vec()),
        ])
        .unwrap();
        assert!(matches!(hub.import_bcfzip("p6-sec", "admin", &xxe_zip, 3_001), Err(WorkshareError::InvalidInput(_))));

        // 4. Deflate ZIP bomb with SPOOFED small declared_uncomp (10 bytes) vs actual 256 KiB (> 100:1 ratio)
        let zeros = vec![0u8; 256 * 1024];
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&zeros).unwrap();
        let compressed = enc.finish().unwrap();
        let mut bomb = Vec::new();
        let name = b"t1/markup.bcf";
        let crc: u32 = 0; // actual ratio check fires during streaming deflate decode
        // Local file header (method = 8 Deflate, spoofed declared_uncomp = 10)
        bomb.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        bomb.extend_from_slice(&20u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&8u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&crc.to_le_bytes());
        bomb.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        bomb.extend_from_slice(&10u32.to_le_bytes());
        bomb.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(name);
        bomb.extend_from_slice(&compressed);
        let cd_offset = bomb.len() as u32;
        // Central directory header (spoofed declared_uncomp = 10)
        bomb.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        bomb.extend_from_slice(&20u16.to_le_bytes());
        bomb.extend_from_slice(&20u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&8u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&crc.to_le_bytes());
        bomb.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        bomb.extend_from_slice(&10u32.to_le_bytes());
        bomb.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u32.to_le_bytes());
        bomb.extend_from_slice(&0u32.to_le_bytes());
        bomb.extend_from_slice(name);
        let cd_size = (bomb.len() as u32) - cd_offset;
        // EOCD
        bomb.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&1u16.to_le_bytes());
        bomb.extend_from_slice(&1u16.to_le_bytes());
        bomb.extend_from_slice(&cd_size.to_le_bytes());
        bomb.extend_from_slice(&cd_offset.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        assert!(matches!(read_zip_hardened(&bomb), Err(WorkshareError::InvalidInput(_))));

        // 5. Duplicate ZIP entries (file & directory) rejected.
        let dup_file_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec()),
            ("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec()),
        ])
        .unwrap();
        assert!(matches!(read_zip_hardened(&dup_file_zip), Err(WorkshareError::InvalidInput(_))));

        let dup_dir_zip = write_zip_stored(&[("t1/".to_string(), Vec::new()), ("t1/".to_string(), Vec::new())]).unwrap();
        assert!(matches!(read_zip_hardened(&dup_dir_zip), Err(WorkshareError::InvalidInput(_))));

        // 6. Standalone <!ENTITY, <?xml-stylesheet, and unknown &custom; entity rejected.
        for bad_xml in [
            b"<?xml version=\"1.0\"?><!ENTITY x \"y\"><Markup><Topic Guid=\"t1\"><Title>A</Title></Topic></Markup>".as_slice(),
            b"<?xml version=\"1.0\"?><?xml-stylesheet href=\"evil.xsl\"?><Markup><Topic Guid=\"t1\"><Title>A</Title></Topic></Markup>"
                .as_slice(),
            b"<?xml version=\"1.0\"?><Markup><Topic Guid=\"t1\"><Title>&custom;</Title></Topic></Markup>".as_slice(),
        ] {
            let z = write_zip_stored(&[
                ("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec()),
                ("t1/markup.bcf".to_string(), bad_xml.to_vec()),
            ])
            .unwrap();
            assert!(matches!(hub.import_bcfzip("p6-sec", "admin", &z, 3_002), Err(WorkshareError::InvalidInput(_))));
        }

        // 7. Intra-archive duplicate topics deduplicated + multi-byte UTF-8 description clamped cleanly.
        let big_utf8_desc = "🔥".repeat(600); // 2400 bytes > MAX_TEXT_FIELD_LEN
        let dup_topic_xml = format!(
            "<?xml version=\"1.0\"?><Markup><Topic Guid=\"t1\" TopicType=\"Clash\"><Title>Dup Topic</Title><Description>{big_utf8_desc}</Description><Priority>High</Priority></Topic></Markup>"
        );
        let intra_dup_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"2.1\"/>".to_vec()),
            ("t1/markup.bcf".to_string(), dup_topic_xml.as_bytes().to_vec()),
            ("t2/markup.bcf".to_string(), dup_topic_xml.as_bytes().to_vec()),
        ])
        .unwrap();
        let rep = hub.import_bcfzip("p6-sec", "admin", &intra_dup_zip, 3_003).unwrap();
        assert_eq!(rep.imported_count, 1);
        assert_eq!(rep.skipped_duplicate_count, 1);

        // 8. Viewer RBAC denied on BCF import & export.
        hub.set_member_role("p6-sec", "admin", "viewer", Role::Viewer).unwrap();
        assert!(matches!(hub.import_bcfzip("p6-sec", "viewer", &intra_dup_zip, 3_005), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.export_bcfzip("p6-sec", "viewer", None), Err(WorkshareError::Unauthorized { .. })));
    }

    #[tokio::test]
    async fn phase6_webhook_worker_live_delivery_retry_dlq_replay_and_ssrf_pin() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        use crate::phase5::{CreateWebhookInput, verify_webhook_signature};
        use crate::sqlite_store::SqliteWorkshareStore;
        use crate::webhook_worker::{WebhookDeliveryStatus, resolve_and_pin_webhook_addr, webhook_backoff_secs};

        // 1. DNS-pinned SSRF check blocks loopback when allow_loopback_http == false,
        //    and formats IPv6 literals with RFC 9110 brackets in Host header.
        assert!(resolve_and_pin_webhook_addr("http://127.0.0.1:8080/hook", false).await.is_err());
        let (_, ipv6_host, _, _) = resolve_and_pin_webhook_addr("http://[::1]:8080/hook", true).await.unwrap();
        assert_eq!(ipv6_host, "[::1]:8080");

        async fn read_full_http_request(sock: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
            let mut raw = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = sock.read(&mut tmp).await.ok()?;
                if n == 0 {
                    return None;
                }
                raw.extend_from_slice(&tmp[..n]);
                if let Some(idx) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break idx;
                }
            };
            let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            let content_len: usize = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
                })
                .unwrap_or(0);
            let body_start = header_end + 4;
            while raw.len() < body_start + content_len {
                let n = sock.read(&mut tmp).await.ok()?;
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&tmp[..n]);
            }
            Some((head, raw[body_start..raw.len().min(body_start + content_len)].to_vec()))
        }

        // 2. Live local HTTP webhook receiver with toggleable status code + full Content-Length HMAC verification.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let recv_addr = listener.local_addr().unwrap();
        let reply_status = Arc::new(AtomicU16::new(500));
        let verified_ok = Arc::new(AtomicUsize::new(0));
        let secret = "whsec_live_worker_test_secret_32bytes".to_string();

        let status_clone = reply_status.clone();
        let ok_clone = verified_ok.clone();
        let secret_clone = secret.clone();
        let receiver = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let Some((head, body)) = read_full_http_request(&mut sock).await else { continue };
                let code = status_clone.load(Ordering::SeqCst);
                if code == 200 {
                    let sig = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("x-revcraft-signature") { Some(v.trim()) } else { None }
                    });
                    if let Some(s) = sig
                        && verify_webhook_signature(&secret_clone, s, &body, 50_000, 100_000)
                    {
                        ok_clone.fetch_add(1, Ordering::SeqCst);
                    }
                }
                let resp = format!("HTTP/1.1 {code} TEST\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("wh.db")).unwrap();
        store.create_project("p6-wh", "Webhook Project", "admin", &[], 10_000).unwrap();
        store.set_member_role("p6-wh", "admin", "editor", Role::Editor, 10_001).unwrap();
        store
            .create_webhook(
                "p6-wh",
                "admin",
                CreateWebhookInput {
                    url: format!("http://127.0.0.1:{}/revcraft-hook", recv_addr.port()),
                    events: vec!["submittal_published".into()],
                    secret: secret.clone(),
                    allow_loopback_http: true,
                },
                10_002,
            )
            .unwrap();

        let enqueued =
            store.enqueue_webhook_event("p6-wh", "submittal_published", &serde_json::json!({"submittal": "sub-1"}), 10_003).unwrap();
        assert_eq!(enqueued, 1);

        // 5 failing attempts -> dead_letter.
        let mut clock = 10_003u64;
        for attempt in 1..=5u32 {
            let sum = store.dispatch_due_webhooks(Some("p6-wh"), clock, 10).await.unwrap();
            assert_eq!(sum.attempted, 1);
            if attempt < 5 {
                assert_eq!(sum.rescheduled, 1);
                clock += webhook_backoff_secs(attempt) + 1;
            } else {
                assert_eq!(sum.dead_lettered, 1);
            }
        }
        let deliveries = store.list_webhook_deliveries("p6-wh", "admin", 10).unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].status, WebhookDeliveryStatus::DeadLetter);
        assert_eq!(deliveries[0].last_http_status, Some(500));

        // Non-Admin cannot view deliveries or replay DLQ.
        assert!(matches!(store.list_webhook_deliveries("p6-wh", "editor", 10), Err(WorkshareError::Unauthorized { .. })));
        let did: i64 = deliveries[0].delivery_id.parse().unwrap();
        assert!(matches!(store.replay_dead_letter("p6-wh", "editor", did, clock + 1), Err(WorkshareError::Unauthorized { .. })));

        // Switch receiver to 200 OK -> Admin replays DLQ -> concurrent dispatchers claim atomically (exactly 1 delivery)!
        reply_status.store(200, Ordering::SeqCst);
        let replayed = store.replay_dead_letter("p6-wh", "admin", did, 50_000).unwrap();
        assert_eq!(replayed.status, WebhookDeliveryStatus::Pending);
        assert_eq!(replayed.attempts, 0);

        let (sum_a, sum_b) =
            tokio::join!(store.dispatch_due_webhooks(Some("p6-wh"), 50_000, 10), store.dispatch_due_webhooks(Some("p6-wh"), 50_000, 10));
        let sum_a = sum_a.unwrap();
        let sum_b = sum_b.unwrap();
        assert_eq!(sum_a.delivered + sum_b.delivered, 1);
        assert_eq!(sum_a.attempted + sum_b.attempted, 1);
        assert_eq!(verified_ok.load(Ordering::SeqCst), 1);

        let final_deliveries = store.list_webhook_deliveries("p6-wh", "admin", 10).unwrap();
        assert_eq!(final_deliveries[0].status, WebhookDeliveryStatus::Delivered);
        assert_eq!(final_deliveries[0].last_http_status, Some(200));

        receiver.abort();
    }

    #[tokio::test]
    async fn phase6_http_e2e_submittals_bcfzip_webhooks_and_sqlite_reopen() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        use crate::auth::AuthConfig;
        use crate::client::WorkshareClient;
        use crate::phase4::{CreateIssueInput, IssueKind, IssuePriority};
        use crate::phase5::{CreateWebhookInput, verify_webhook_signature};
        use crate::phase6::{CdeState, CreateSubmittalInput, ReviewSubmittalInput, SubmittalReviewDecision};
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;
        use crate::webhook_worker::WebhookDeliveryStatus;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("p6.db");
        let store = SqliteWorkshareStore::open(&db_path).unwrap();
        let auth = AuthConfig::new("p6-http-e2e-jwt-secret-32-bytes!!").unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();

        let admin_tok = auth.issue_jwt("admin", 3_600, now, None).unwrap();
        let rev_tok = auth.issue_jwt("reviewer", 3_600, now, None).unwrap();

        let state = WorkshareServerState::new(store, auth);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, build_router(state)).await;
        });

        // Local webhook sink verifying HMAC-SHA256 signature over full Content-Length body.
        let hook_secret = "whsec_phase6_e2e_signing_secret_32b".to_string();
        let hook_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let hook_hits = Arc::new(AtomicUsize::new(0));
        let hook_status = Arc::new(AtomicU16::new(200));
        let hits_clone = hook_hits.clone();
        let status_clone = hook_status.clone();
        let sec_clone = hook_secret.clone();
        let hook_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = hook_listener.accept().await else { break };
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let Ok(n) = sock.read(&mut tmp).await else { break 0 };
                    if n == 0 {
                        break 0;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if let Some(idx) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break idx;
                    }
                };
                if header_end == 0 {
                    continue;
                }
                let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                let content_len: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
                    })
                    .unwrap_or(0);
                let body_start = header_end + 4;
                while raw.len() < body_start + content_len {
                    let Ok(n) = sock.read(&mut tmp).await else { break };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                }
                let body = &raw[body_start..raw.len().min(body_start + content_len)];
                let code = status_clone.load(Ordering::SeqCst);
                if code == 200 {
                    let sig = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("x-revcraft-signature") { Some(v.trim()) } else { None }
                    });
                    let ts_now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
                    if let Some(s) = sig
                        && verify_webhook_signature(&sec_clone, s, body, ts_now, 300)
                    {
                        hits_clone.fetch_add(1, Ordering::SeqCst);
                    }
                }
                let resp = format!("HTTP/1.1 {code} TEST\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let base = format!("http://{addr}");
        let admin = WorkshareClient::new(&base, &admin_tok).unwrap();
        let reviewer = WorkshareClient::new(&base, &rev_tok).unwrap();

        admin.create_project("p6-e2e", "Phase 6 E2E Tower", &[]).await.unwrap();
        admin.set_member_role("p6-e2e", "reviewer", Role::Reviewer).await.unwrap();

        admin
            .create_webhook(
                "p6-e2e",
                &CreateWebhookInput {
                    url: format!("http://127.0.0.1:{}/hook", hook_addr.port()),
                    events: vec!["submittal_published".into(), "bcf_imported".into()],
                    secret: hook_secret.clone(),
                    allow_loopback_http: true,
                },
            )
            .await
            .unwrap();

        // Full ISO 19650 submittal lifecycle over HTTP (including archive_submittal).
        let sub = admin
            .create_submittal(
                "p6-e2e",
                &CreateSubmittalInput {
                    title: "IFC Structural Set".into(),
                    description: "Foundations & Core".into(),
                    discipline: "Structure".into(),
                    suitability_code: "S4".into(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["reviewer".into()],
                    submit_for_review: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(sub.cde_state, CdeState::Shared);

        reviewer
            .review_submittal(
                "p6-e2e",
                &sub.id,
                &ReviewSubmittalInput { decision: SubmittalReviewDecision::Approved, comment: "Approved for IFC".into() },
            )
            .await
            .unwrap();
        let pub_sub = admin.publish_submittal("p6-e2e", &sub.id).await.unwrap();
        assert_eq!(pub_sub.cde_state, CdeState::Published);
        assert_eq!(pub_sub.suitability_code, "A1");

        let arch_sub = admin.archive_submittal("p6-e2e", &sub.id).await.unwrap();
        assert_eq!(arch_sub.cde_state, CdeState::Archived);

        // Create issue -> export .bcfzip over HTTP -> import into second project (with webhook) over HTTP.
        admin
            .create_issue(
                "p6-e2e",
                &CreateIssueInput {
                    title: "Slab opening missing".into(),
                    description: "Add 400x400 shaft penetration".into(),
                    kind: IssueKind::Constructability,
                    priority: IssuePriority::High,
                    assignee: None,
                    due_date: None,
                    element_ids: vec![],
                    viewpoint: None,
                },
            )
            .await
            .unwrap();
        let bcf_bytes = admin.export_bcfzip("p6-e2e").await.unwrap();
        admin.create_project("p6-e2e-2", "Phase 6 Target", &[]).await.unwrap();
        admin
            .create_webhook(
                "p6-e2e-2",
                &CreateWebhookInput {
                    url: format!("http://127.0.0.1:{}/hook", hook_addr.port()),
                    events: vec!["bcf_imported".into()],
                    secret: hook_secret.clone(),
                    allow_loopback_http: true,
                },
            )
            .await
            .unwrap();
        let imp = admin.import_bcfzip("p6-e2e-2", &bcf_bytes).await.unwrap();
        assert_eq!(imp.imported_count, 1);

        // Non-Admin (Reviewer) must get Unauthorized (403) on webhook delivery admin endpoints.
        assert!(matches!(reviewer.list_webhook_deliveries("p6-e2e", 10).await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(reviewer.dispatch_webhooks("p6-e2e", 10).await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(reviewer.replay_dead_letter("p6-e2e", 1).await, Err(WorkshareError::Unauthorized { .. })));

        // Dispatch queued webhook deliveries for both submittal_published and bcf_imported with HMAC verification!
        let dispatch1 = admin.dispatch_webhooks("p6-e2e", 10).await.unwrap();
        assert_eq!(dispatch1.delivered, 1);
        let dispatch2 = admin.dispatch_webhooks("p6-e2e-2", 10).await.unwrap();
        assert_eq!(dispatch2.delivered, 1);
        assert_eq!(hook_hits.load(Ordering::SeqCst), 2);
        let deliveries = admin.list_webhook_deliveries("p6-e2e", 10).await.unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].status, WebhookDeliveryStatus::Delivered);

        // Verify HTTP replay_dead_letter rejects non-dead-letter row with Conflict (409).
        let d_id: i64 = deliveries[0].delivery_id.parse().unwrap();
        assert!(matches!(admin.replay_dead_letter("p6-e2e", d_id).await, Err(WorkshareError::Conflict(_))));

        srv.abort();
        hook_srv.abort();

        // Cold SQLite reopen persistence check.
        let reopened = SqliteWorkshareStore::open(&db_path).unwrap();
        let persisted_subs = reopened.list_submittals("p6-e2e", "admin", Some(CdeState::Archived)).unwrap();
        assert_eq!(persisted_subs.len(), 1);
        assert_eq!(reopened.list_issues("p6-e2e-2", "admin", None).unwrap().len(), 1);
        let persisted_deliv = reopened.list_webhook_deliveries("p6-e2e", "admin", 10).unwrap();
        assert_eq!(persisted_deliv.len(), 1);
        assert_eq!(persisted_deliv[0].status, WebhookDeliveryStatus::Delivered);
    }

    #[tokio::test]
    async fn phase7_rustls_https_webhook_egress_succeeds_and_fails_closed_on_untrusted_cert() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        use crate::phase5::verify_webhook_signature;
        use crate::webhook_worker::{
            WebhookDeliveryRecord, WebhookDeliveryStatus, WebhookTlsConfig, dispatch_signed_webhook_http_with_tls,
        };

        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
        let cert_der = certified.cert.der().to_vec();
        let key_der = certified.key_pair.serialize_der();

        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(cert_der.clone())],
                rustls_pki_types::PrivateKeyDer::Pkcs8(rustls_pki_types::PrivatePkcs8KeyDer::from(key_der)),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hook_secret = "phase7-tls-webhook-secret-9999".to_string();
        let secret_srv = hook_secret.clone();
        let verified_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = verified_hits.clone();
        let observed_req_lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let req_lines_srv = observed_req_lines.clone();

        let srv = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acc = acceptor.clone();
                let sec = secret_srv.clone();
                let hits = hits_srv.clone();
                let req_lines = req_lines_srv.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acc.accept(tcp).await else {
                        return;
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = tls.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let hdr_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    if let Some(first_line) = hdr_str.lines().next() {
                        req_lines.lock().unwrap().push(first_line.to_string());
                    }
                    let content_len: usize = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let Ok(n) = tls.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = &buf[header_end..header_end + content_len];
                    let sig = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("x-revcraft-signature").then(|| v.trim().to_string())
                        })
                        .unwrap_or_default();
                    if verify_webhook_signature(&sec, &sig, body, 1_700_000_100, 300) {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                    } else {
                        let _ = tls.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 7\r\nConnection: close\r\n\r\nbad sig").await;
                    }
                    let _ = tls.shutdown().await;
                });
            }
        });

        let delivery = WebhookDeliveryRecord {
            delivery_id: "1".to_string(),
            project_id: "p7-tls".to_string(),
            webhook_id: "wh-1".to_string(),
            target_url: format!("https://127.0.0.1:{}/hook", addr.port()),
            event_type: "submittal_published".to_string(),
            payload_json: r#"{"event":"submittal_published","id":"sub-1"}"#.to_string(),
            status: WebhookDeliveryStatus::InFlight,
            attempts: 1,
            max_attempts: 5,
            next_attempt_at_s: 1_700_000_100,
            last_http_status: None,
            last_error: None,
            created_at_s: 1_700_000_090,
            updated_at_s: 1_700_000_100,
        };

        // 1. Trusted custom root CA succeeds over native rustls TLS 1.2/1.3 with HMAC verification.
        let custom_tls = WebhookTlsConfig::with_custom_root_ca_der(cert_der).unwrap();
        let status =
            dispatch_signed_webhook_http_with_tls(&delivery, &hook_secret, true, 1_700_000_100, Some(custom_tls.clone())).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(verified_hits.load(Ordering::SeqCst), 1);

        // 2. Query + fragment URL without slash (`?a=1#frag`) normalizes to `/?a=1` and strips `#frag`.
        let mut query_delivery = delivery.clone();
        query_delivery.target_url = format!("https://127.0.0.1:{}?a=1#frag", addr.port());
        let status_q =
            dispatch_signed_webhook_http_with_tls(&query_delivery, &hook_secret, true, 1_700_000_100, Some(custom_tls)).await.unwrap();
        assert_eq!(status_q, 200);
        assert_eq!(verified_hits.load(Ordering::SeqCst), 2);
        {
            let lines = observed_req_lines.lock().unwrap();
            assert_eq!(lines.last().map(String::as_str), Some("POST /?a=1 HTTP/1.1"));
        }

        // 3. Default WebPKI roots must fail closed against the self-signed certificate.
        let default_tls = WebhookTlsConfig::default_webpki().unwrap();
        let err = dispatch_signed_webhook_http_with_tls(&delivery, &hook_secret, true, 1_700_000_101, Some(default_tls)).await.unwrap_err();
        assert!(err.contains("TLS handshake failed"), "expected TLS handshake failure, got {err:?}");

        // 4. Trusted CA with mismatched SAN (`other.example` vs `127.0.0.1`) must fail closed on SNI/hostname verification.
        let mismatched = rcgen::generate_simple_self_signed(vec!["other.example".to_string()]).unwrap();
        let mismatched_cert_der = mismatched.cert.der().to_vec();
        let mismatched_key_der = mismatched.key_pair.serialize_der();
        #[allow(deprecated)]
        let mismatch_provider = Arc::new(rustls::crypto::ring::default_provider());
        let mismatch_server_cfg = rustls::ServerConfig::builder_with_provider(mismatch_provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(mismatched_cert_der.clone())],
                rustls_pki_types::PrivateKeyDer::Pkcs8(rustls_pki_types::PrivatePkcs8KeyDer::from(mismatched_key_der)),
            )
            .unwrap();
        let mismatch_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(mismatch_server_cfg));
        let mismatch_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mismatch_addr = mismatch_listener.local_addr().unwrap();
        let mismatch_srv = tokio::spawn(async move {
            if let Ok((tcp, _)) = mismatch_listener.accept().await {
                let _ = mismatch_acceptor.accept(tcp).await;
            }
        });
        let mismatch_tls = WebhookTlsConfig::with_custom_root_ca_der(mismatched_cert_der).unwrap();
        let mut mismatch_delivery = delivery.clone();
        mismatch_delivery.target_url = format!("https://127.0.0.1:{}/hook", mismatch_addr.port());
        let mismatch_err = dispatch_signed_webhook_http_with_tls(&mismatch_delivery, &hook_secret, true, 1_700_000_102, Some(mismatch_tls))
            .await
            .unwrap_err();
        assert!(mismatch_err.contains("TLS handshake failed"), "expected SNI/SAN mismatch TLS failure, got {mismatch_err:?}");

        mismatch_srv.abort();
        srv.abort();
    }

    #[test]
    fn phase7_enterprise_oidc_jwks_es256_rotation_and_adversarial_rejections() {
        use base64::Engine as _;
        use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
        use ring::hmac;
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};

        use crate::auth::AuthConfig;

        // Throwaway test-only 2048-bit RSA PKCS#1 DER key for RS256 E2E signing verification.
        const TEST_RSA2048_PKCS1_DER_B64: &str = "MIIEogIBAAKCAQEA2S96XdyqXNRO+ZeaCfMSGOLIp04wzJL9L7Ds5PLR7tp9PUyrk4qMcxC2DGBaI/jHv6F4F/kHgrvtaVY7XxGNwbMse3qcHpghM2kvt95eEDcgZquiOm49jIO0SbrjgV2+sjBKIJXhX5CQrad9+eGLqwOlK4IObsKkCYMa0W6CzJR8/icu03L1buzLZXBQ7hif05geSk0It3hayimAKF/cxxyG8jXNPIXf0HQM2FUc204tLETArLghOuq87JfWSS2sEV6tlGWh7ffV0Vle60CUy13z6HvRCjoqpOBLWynWktePIKqZD1hNwjMgbj845M+toUGD97sPQUZ4XK/x/YvTnwIDAQABAoIBAA8UNvc9rbhckeUjYPGwO4FDJvJIFqbwIlMFgipn2iqEEe5Hx0vVnT2/RccjM2727rYVLwzfCztI8p6oet51Y2BfoRwrnZuZgrNFP30RG8/IEWBU1KJ2P/YPDjKQ9AsUfVEgKC1jVUP4z2AMgSMbGpgzhxa3uhUiP22yTrzcDYnIOWBuABYQkyH8k2MV5KNwE4VzFluIihSr1njhkf7jv8JRlGxSlQOII3TRaUtvGm9LEGWgr1VMAoMt0i/r+inC5D6IBQDcnV4eu9mVw3IuHfPd+Cqp+URFKHI1K74zVUEoPPqZ0Chw1Xn5JzsB/LZRMkOuO9sDDYQmEGGyAIj60eECgYEA8UdwTXCKV3DL5Tp7z3IyKm64KJCzwaa0V29t2yN6OlQt1veo74kJKh5mfVhXVLdnZeViMVptpnbFFDB3tf346vyKQnay74CM9aVFtiGJZWLUKm+1CAqJx2V8k8O+5/CnBuwsf70recH6GERhTXNSzm4gBiruS9wqrD6qmlTOLn8CgYEA5m+4FGvh+f7uvVJ2kfgCwq/PLTYCK8t759u4SQPJQGZZI8CBtRB9Dq9oIEnpLbxjsl/QTh19IppYPIx7Ok+NzCG6GtGKjP2l4Innz5yXFJdXy+4vzS0zFxOtT2lVyihkkQJ6b8y2p7cME6Qoe2/0gfsmiyX4a7WMhBGowp98CuECgYABcIKsA5rfsK2WvYWVlEHWXPi+TTa1VhBHYUPPheOpy2zGlo2seC3U0X+dCdTjjYCRbA/s6XQ0BQth9nQQYuaESGNuyBSDN0ogAQ9sacDPGQrZAfebh6yQwvs+SnGuIpJsiSYu0Osce9rJIEdQVfrNfny0bLclPrgGdQ1BhHYCcwKBgA/F+e277L32C1V+PYuEVHwLGL1ZgxCIXzThv12QGsiDuPpPhRFlzYmhzBjZtlJhINnm4RVXw2cI9Z0/aHf3Vhdw/5IyYa+A9UfHaMy3RUgti97zsOX0gBjGSgizhyHNXgTnDIZ2ltIoH3WAuRyp7yyuilbgBH8q8DFiHBEmZZFBAoGAS+/4dDJgoU9E+wKg29T8vlMLc/E2rZVzuRTXW1s6LeEGeHkvYEa1Qqzu/JXvTxpbtsyMUIZLD6dQ/qHY9EXs2rq8hh9td5UU4AZnoucOe8SeIRmNX3V2ngzhYp8/LoRrBOxjfhlcjWoOjh51uspd0/b37Ds+oN64bvjGkkW66oo=";

        let rng = SystemRandom::new();
        let pkcs8_1 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp1 = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_1.as_ref(), &rng).unwrap();
        let pkcs8_2 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp2 = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_2.as_ref(), &rng).unwrap();

        let rsa_der = STANDARD.decode(TEST_RSA2048_PKCS1_DER_B64).unwrap();
        let rsa_kp = RsaKeyPair::from_der(&rsa_der).unwrap();
        // Extract (n, e) big-endian unsigned bytes from PKCS#1 RSAPublicKey DER (`SEQUENCE { INTEGER n, INTEGER e }`).
        fn read_der_tlv(buf: &[u8], expected_tag: u8) -> (&[u8], &[u8]) {
            assert_eq!(buf[0], expected_tag);
            let (len, hdr) = if buf[1] & 0x80 == 0 {
                (buf[1] as usize, 2)
            } else {
                let nbytes = (buf[1] & 0x7f) as usize;
                let mut l = 0usize;
                for &b in &buf[2..2 + nbytes] {
                    l = (l << 8) | (b as usize);
                }
                (l, 2 + nbytes)
            };
            (&buf[hdr..hdr + len], &buf[hdr + len..])
        }
        let (seq_body, _) = read_der_tlv(rsa_kp.public_key().as_ref(), 0x30);
        let (n_raw, rest) = read_der_tlv(seq_body, 0x02);
        let (e_raw, _) = read_der_tlv(rest, 0x02);
        let rsa_n = n_raw.strip_prefix(&[0x00]).unwrap_or(n_raw);
        let rsa_e = e_raw.strip_prefix(&[0x00]).unwrap_or(e_raw);

        let pub1 = kp1.public_key().as_ref();
        assert_eq!(pub1.len(), 65);
        assert_eq!(pub1[0], 0x04);
        let pub2 = kp2.public_key().as_ref();
        assert_eq!(pub2.len(), 65);

        let jwks = serde_json::json!({
            "keys": [
                {
                    "kty": "EC",
                    "crv": "P-256",
                    "kid": "es-k1",
                    "x": URL_SAFE_NO_PAD.encode(&pub1[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&pub1[33..65])
                },
                {
                    "kty": "EC",
                    "crv": "P-256",
                    "kid": "es-k2",
                    "x": URL_SAFE_NO_PAD.encode(&pub2[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&pub2[33..65])
                },
                {
                    "kty": "RSA",
                    "kid": "rsa-k1",
                    "n": URL_SAFE_NO_PAD.encode(rsa_n),
                    "e": URL_SAFE_NO_PAD.encode(rsa_e)
                }
            ]
        })
        .to_string();

        let mut auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).unwrap();
        auth.add_oidc_provider_jwks_json("https://idp.studio.test", "revcraft-client", Some("email"), &jwks).unwrap();

        let sign_es256 = |kp: &EcdsaKeyPair, kid: &str, payload: serde_json::Value| -> String {
            let hdr = URL_SAFE_NO_PAD.encode(serde_json::json!({"alg": "ES256", "typ": "JWT", "kid": kid}).to_string());
            let body = URL_SAFE_NO_PAD.encode(payload.to_string());
            let signing_input = format!("{hdr}.{body}");
            let sig = kp.sign(&rng, signing_input.as_bytes()).unwrap();
            format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
        };

        let sign_rs256 = |kp: &RsaKeyPair, kid: &str, payload: serde_json::Value| -> String {
            let hdr = URL_SAFE_NO_PAD.encode(serde_json::json!({"alg": "RS256", "typ": "JWT", "kid": kid}).to_string());
            let body = URL_SAFE_NO_PAD.encode(payload.to_string());
            let signing_input = format!("{hdr}.{body}");
            let mut sig = vec![0u8; kp.public().modulus_len()];
            kp.sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig).unwrap();
            format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig))
        };

        let now_s = 1_700_000_500;
        // Valid ES256 with kid-1 + string aud + email mapping.
        let tok1 = sign_es256(
            &kp1,
            "es-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-123",
                "email": "alice@studio.test",
                "iat": now_s - 10,
                "exp": now_s + 600
            }),
        );
        let p1 = auth.verify_jwt(&tok1, now_s).unwrap();
        assert_eq!(p1.user, "alice@studio.test");

        // Key rotation: valid ES256 with kid-2 + array aud + nbf.
        let tok2 = sign_es256(
            &kp2,
            "es-k2",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": ["other-app", "revcraft-client"],
                "sub": "oid-456",
                "email": "bob@studio.test",
                "nbf": now_s - 5,
                "iat": now_s - 5,
                "exp": now_s + 600
            }),
        );
        let p2 = auth.verify_jwt(&tok2, now_s).unwrap();
        assert_eq!(p2.user, "bob@studio.test");

        // Valid RS256 end-to-end signed token + tampered RS256 rejection.
        let tok_rsa = sign_rs256(
            &rsa_kp,
            "rsa-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-rsa-789",
                "email": "carol@studio.test",
                "iat": now_s - 10,
                "exp": now_s + 600
            }),
        );
        let p_rsa = auth.verify_jwt(&tok_rsa, now_s).unwrap();
        assert_eq!(p_rsa.user, "carol@studio.test");

        let mut tampered_rsa = tok_rsa.clone();
        tampered_rsa.pop();
        tampered_rsa.push(if tok_rsa.ends_with('A') { 'B' } else { 'A' });
        let err_rsa = auth.verify_jwt(&tampered_rsa, now_s).unwrap_err();
        assert!(matches!(&err_rsa, WorkshareError::Unauthenticated(m) if m.contains("invalid RS256 OIDC signature")), "got {err_rsa:?}");

        // Adversarial 1: alg=none rejected.
        let none_hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT","kid":"es-k1"}"#);
        let valid_body = tok1.split('.').nth(1).unwrap();
        let err_none = auth.verify_jwt(&format!("{none_hdr}.{valid_body}."), now_s).unwrap_err();
        assert!(matches!(&err_none, WorkshareError::Unauthenticated(m) if m.contains("unsupported JWT alg")), "got {err_none:?}");

        // Adversarial 2: wrong audience rejected (with valid `sub` so aud check is what fires).
        let bad_aud = sign_es256(
            &kp1,
            "es-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "wrong-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s + 600
            }),
        );
        let err_aud = auth.verify_jwt(&bad_aud, now_s).unwrap_err();
        assert!(matches!(&err_aud, WorkshareError::Unauthenticated(m) if m.contains("invalid OIDC JWT audience")), "got {err_aud:?}");

        // Adversarial 3: wrong issuer rejected.
        let bad_iss = sign_es256(
            &kp1,
            "es-k1",
            serde_json::json!({
                "iss": "https://evil.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s + 600
            }),
        );
        let err_iss = auth.verify_jwt(&bad_iss, now_s).unwrap_err();
        assert!(matches!(&err_iss, WorkshareError::Unauthenticated(m) if m.contains("untrusted OIDC issuer")), "got {err_iss:?}");

        // Adversarial 4: unknown kid rejected.
        let bad_kid = sign_es256(
            &kp1,
            "unknown-kid",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s + 600
            }),
        );
        let err_kid = auth.verify_jwt(&bad_kid, now_s).unwrap_err();
        assert!(matches!(&err_kid, WorkshareError::Unauthenticated(m) if m.contains("unknown OIDC JWKS kid")), "got {err_kid:?}");

        // Adversarial 5: expired & future nbf rejected.
        let expired = sign_es256(
            &kp1,
            "es-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s - 1
            }),
        );
        let err_exp = auth.verify_jwt(&expired, now_s).unwrap_err();
        assert!(matches!(&err_exp, WorkshareError::Unauthenticated(m) if m.contains("OIDC JWT expired")), "got {err_exp:?}");

        let future_nbf = sign_es256(
            &kp1,
            "es-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "nbf": now_s + 300,
                "exp": now_s + 600
            }),
        );
        let err_nbf = auth.verify_jwt(&future_nbf, now_s).unwrap_err();
        assert!(matches!(&err_nbf, WorkshareError::Unauthenticated(m) if m.contains("not yet valid")), "got {err_nbf:?}");

        // Adversarial 6: tampered ES256 signature rejected (flip bit 0 of decoded signature bytes).
        let parts: Vec<&str> = tok1.split('.').collect();
        let mut sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        sig_bytes[0] ^= 0x01;
        let tampered = format!("{}.{}.{}", parts[0], parts[1], URL_SAFE_NO_PAD.encode(&sig_bytes));
        let err_tamper = auth.verify_jwt(&tampered, now_s).unwrap_err();
        assert!(
            matches!(&err_tamper, WorkshareError::Unauthenticated(m) if m.contains("invalid ES256 OIDC signature")),
            "got {err_tamper:?}"
        );

        // Adversarial 7: algorithm-confusion attacks rejected.
        // 7a: HS256 signed with JWK public key bytes must NOT verify against OIDC JWK or HS256 secret.
        let hs_hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT","kid":"rsa-k1"}"#);
        let hs_body = URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "attacker",
                "email": "attacker@studio.test",
                "iat": now_s,
                "exp": now_s + 600
            })
            .to_string(),
        );
        let hs_input = format!("{hs_hdr}.{hs_body}");
        let forged_hmac = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, rsa_n), hs_input.as_bytes());
        let hs_confused = format!("{hs_input}.{}", URL_SAFE_NO_PAD.encode(forged_hmac.as_ref()));
        let err_hs = auth.verify_jwt(&hs_confused, now_s).unwrap_err();
        assert!(matches!(&err_hs, WorkshareError::Unauthenticated(m) if m.contains("invalid JWT signature")), "got {err_hs:?}");

        // 7b: RS256 header referencing an EC JWK kid must fail closed.
        let rs_on_ec = sign_rs256(
            &rsa_kp,
            "es-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s + 600
            }),
        );
        let err_rs_ec = auth.verify_jwt(&rs_on_ec, now_s).unwrap_err();
        assert!(matches!(&err_rs_ec, WorkshareError::Unauthenticated(m) if m.contains("does not match JWK key type")), "got {err_rs_ec:?}");

        // 7c: ES256 header referencing an RSA JWK kid must fail closed.
        let es_on_rsa = sign_es256(
            &kp1,
            "rsa-k1",
            serde_json::json!({
                "iss": "https://idp.studio.test",
                "aud": "revcraft-client",
                "sub": "oid-test",
                "email": "alice@studio.test",
                "exp": now_s + 600
            }),
        );
        let err_es_rsa = auth.verify_jwt(&es_on_rsa, now_s).unwrap_err();
        assert!(
            matches!(&err_es_rsa, WorkshareError::Unauthenticated(m) if m.contains("does not match JWK key type")),
            "got {err_es_rsa:?}"
        );

        // Adversarial 8: JWKS ingestion hardening (weak RSA, zero-padded weak RSA, even exponent, duplicate kid).
        let weak_rsa = serde_json::json!({
            "keys": [{
                "kty": "RSA",
                "kid": "weak-rsa",
                "n": URL_SAFE_NO_PAD.encode(vec![0xABu8; 128]),
                "e": URL_SAFE_NO_PAD.encode([0x01u8, 0x00, 0x01])
            }]
        })
        .to_string();
        assert!(matches!(
            auth.add_oidc_provider_jwks_json("https://weak.test", "app", Some("sub"), &weak_rsa),
            Err(WorkshareError::InvalidInput(_))
        ));

        let mut padded_weak_n = vec![0x00u8; 128];
        padded_weak_n.extend_from_slice(&[0xABu8; 128]);
        let padded_weak_rsa = serde_json::json!({
            "keys": [{
                "kty": "RSA",
                "kid": "padded-weak",
                "n": URL_SAFE_NO_PAD.encode(&padded_weak_n),
                "e": URL_SAFE_NO_PAD.encode([0x01u8, 0x00, 0x01])
            }]
        })
        .to_string();
        assert!(matches!(
            auth.add_oidc_provider_jwks_json("https://padded.test", "app", Some("sub"), &padded_weak_rsa),
            Err(WorkshareError::InvalidInput(_))
        ));

        let even_exp_rsa = serde_json::json!({
            "keys": [{
                "kty": "RSA",
                "kid": "even-exp",
                "n": URL_SAFE_NO_PAD.encode(rsa_n),
                "e": URL_SAFE_NO_PAD.encode([0x01u8, 0x00, 0x02])
            }]
        })
        .to_string();
        assert!(matches!(
            auth.add_oidc_provider_jwks_json("https://even.test", "app", Some("sub"), &even_exp_rsa),
            Err(WorkshareError::InvalidInput(_))
        ));

        let dup_kid_jwks = serde_json::json!({
            "keys": [
                {
                    "kty": "EC",
                    "crv": "P-256",
                    "kid": "dup-k",
                    "x": URL_SAFE_NO_PAD.encode(&pub1[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&pub1[33..65])
                },
                {
                    "kty": "EC",
                    "crv": "P-256",
                    "kid": "dup-k",
                    "x": URL_SAFE_NO_PAD.encode(&pub2[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&pub2[33..65])
                }
            ]
        })
        .to_string();
        assert!(matches!(
            auth.add_oidc_provider_jwks_json("https://dup.test", "app", Some("sub"), &dup_kid_jwks),
            Err(WorkshareError::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn phase7_bcf_3_0_and_clipping_planes_section_box_roundtrip_and_http_e2e() {
        use crate::auth::AuthConfig;
        use crate::bcf_zip::{BcfVersion, read_zip_hardened, write_zip_stored};
        use crate::client::WorkshareClient;
        use crate::phase4::{CreateIssueInput, IssueKind, IssuePriority, IssueViewpoint};
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("phase7_bcf3.db");
        let store = SqliteWorkshareStore::open(&db_path).unwrap();
        let auth = AuthConfig::new(b"phase7-bcf3-jwt-secret-0123456789".to_vec()).unwrap();
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let admin_tok = auth.issue_jwt("admin", 3600, now_s, None).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(WorkshareServerState::new(store, auth));
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let admin = WorkshareClient::new(format!("http://{addr}"), admin_tok.clone()).unwrap();
        admin.create_project("p7-src", "BCF 3.0 Source", &[]).await.unwrap();
        let issue = admin
            .create_issue(
                "p7-src",
                &CreateIssueInput {
                    title: "Duct vs Beam Level 3".into(),
                    description: "Clipping box centered on grid B4".into(),
                    kind: IssueKind::Clash,
                    priority: IssuePriority::Critical,
                    assignee: Some("admin".into()),
                    due_date: Some("2026-12-31".into()),
                    element_ids: vec![],
                    viewpoint: Some(IssueViewpoint {
                        camera_position_m: [10.0, 20.0, 5.0],
                        camera_target_m: [0.0, 0.0, 2.0],
                        camera_up: [0.0, 0.0, 1.0],
                        section_box_min_m: Some([-5.0, -2.5, 0.0]),
                        section_box_max_m: Some([12.5, 8.0, 4.25]),
                    }),
                },
            )
            .await
            .unwrap();
        admin.add_issue_comment("p7-src", &issue.id, "Check clearance under W18x50").await.unwrap();

        // Export BCF 3.0 over HTTP (?version=3.0).
        let bcf3_bytes = admin.export_bcfzip_with_version("p7-src", BcfVersion::V3_0).await.unwrap();
        let entries = read_zip_hardened(&bcf3_bytes).unwrap();
        let ver_xml = std::str::from_utf8(entries.get("bcf.version").unwrap()).unwrap();
        assert!(ver_xml.contains("VersionId=\"3.0\""));
        let markup_xml = std::str::from_utf8(entries.get(&format!("{}/markup.bcf", issue.id)).unwrap()).unwrap();
        assert!(markup_xml.contains("<Header/>"));
        assert!(markup_xml.contains("<Comments>"));
        assert!(markup_xml.find("</Comments>").unwrap() < markup_xml.find("</Topic>").unwrap());
        let vp_xml = std::str::from_utf8(entries.get(&format!("{}/viewpoint.bcfv", issue.id)).unwrap()).unwrap();
        assert!(vp_xml.contains("<ClippingPlanes>"));
        assert_eq!(vp_xml.matches("<ClippingPlane>").count(), 6);

        // Import BCF 3.0 into target project over HTTP and verify section box round-trip.
        admin.create_project("p7-dst", "BCF 3.0 Target", &[]).await.unwrap();
        let rep = admin.import_bcfzip("p7-dst", &bcf3_bytes).await.unwrap();
        assert_eq!(rep.imported_count, 1);
        let imported_issues = admin.list_issues("p7-dst", None).await.unwrap();
        assert_eq!(imported_issues.len(), 1);
        let vp = imported_issues[0].viewpoint.as_ref().unwrap();
        let min = vp.section_box_min_m.unwrap();
        let max = vp.section_box_max_m.unwrap();
        for (a, b) in min.iter().zip([-5.0, -2.5, 0.0].iter()) {
            assert!((a - b).abs() < 1e-5, "section_box_min mismatch: {a} vs {b}");
        }
        for (a, b) in max.iter().zip([12.5, 8.0, 4.25].iter()) {
            assert!((a - b).abs() < 1e-5, "section_box_max mismatch: {a} vs {b}");
        }

        // Unsupported BCF version in bcf.version (both double- and single-quoted VersionId='4.0') must fail closed.
        let bad_ver_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"4.0\"/>".to_vec()),
            ("t1/markup.bcf".to_string(), b"<Markup><Topic><Title>X</Title><Description>Y</Description></Topic></Markup>".to_vec()),
        ])
        .unwrap();
        assert!(matches!(admin.import_bcfzip("p7-dst", &bad_ver_zip).await, Err(WorkshareError::InvalidInput(_))));

        let bad_ver_single_quote_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId='4.0'/>".to_vec()),
            ("t1/markup.bcf".to_string(), b"<Markup><Topic><Title>X</Title><Description>Y</Description></Topic></Markup>".to_vec()),
        ])
        .unwrap();
        assert!(matches!(admin.import_bcfzip("p7-dst", &bad_ver_single_quote_zip).await, Err(WorkshareError::InvalidInput(_))));

        // Negative <ClippingPlanes>: inverted section box (min >= max) fails closed.
        let inverted_vp = b"<VisualizationInfo><PerspectiveCamera><CameraViewPoint><X>1</X><Y>1</Y><Z>1</Z></CameraViewPoint><CameraDirection><X>-1</X><Y>0</Y><Z>0</Z></CameraDirection><CameraUpVector><X>0</X><Y>0</Y><Z>1</Z></CameraUpVector></PerspectiveCamera><ClippingPlanes>\
            <ClippingPlane><Location><X>5.0</X><Y>0</Y><Z>0</Z></Location><Direction><X>-1</X><Y>0</Y><Z>0</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>2.0</X><Y>0</Y><Z>0</Z></Location><Direction><X>1</X><Y>0</Y><Z>0</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>0</X><Y>0</Y><Z>0</Z></Location><Direction><X>0</X><Y>-1</Y><Z>0</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>0</X><Y>4</Y><Z>0</Z></Location><Direction><X>0</X><Y>1</Y><Z>0</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>0</X><Y>0</Y><Z>0</Z></Location><Direction><X>0</X><Y>0</Y><Z>-1</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>0</X><Y>0</Y><Z>4</Z></Location><Direction><X>0</X><Y>0</Y><Z>1</Z></Direction></ClippingPlane>\
            </ClippingPlanes></VisualizationInfo>";
        let inverted_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"3.0\"/>".to_vec()),
            ("inv/markup.bcf".to_string(), b"<Markup><Topic><Title>Inv</Title><Description>D</Description></Topic></Markup>".to_vec()),
            ("inv/viewpoint.bcfv".to_string(), inverted_vp.to_vec()),
        ])
        .unwrap();
        assert!(matches!(admin.import_bcfzip("p7-dst", &inverted_zip).await, Err(WorkshareError::InvalidInput(_))));

        // Negative <ClippingPlanes>: duplicate axis-aligned clipping plane on same axis+sign fails closed.
        let dup_plane_vp = b"<VisualizationInfo><PerspectiveCamera><CameraViewPoint><X>1</X><Y>1</Y><Z>1</Z></CameraViewPoint><CameraDirection><X>-1</X><Y>0</Y><Z>0</Z></CameraDirection><CameraUpVector><X>0</X><Y>0</Y><Z>1</Z></CameraUpVector></PerspectiveCamera><ClippingPlanes>\
            <ClippingPlane><Location><X>1</X><Y>0</Y><Z>0</Z></Location><Direction><X>-1</X><Y>0</Y><Z>0</Z></Direction></ClippingPlane>\
            <ClippingPlane><Location><X>2</X><Y>0</Y><Z>0</Z></Location><Direction><X>-1</X><Y>0</Y><Z>0</Z></Direction></ClippingPlane>\
            </ClippingPlanes></VisualizationInfo>";
        let dup_plane_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"3.0\"/>".to_vec()),
            ("dup/markup.bcf".to_string(), b"<Markup><Topic><Title>Dup</Title><Description>D</Description></Topic></Markup>".to_vec()),
            ("dup/viewpoint.bcfv".to_string(), dup_plane_vp.to_vec()),
        ])
        .unwrap();
        assert!(matches!(admin.import_bcfzip("p7-dst", &dup_plane_zip).await, Err(WorkshareError::InvalidInput(_))));

        // Negative <ClippingPlanes>: > 64 ClippingPlane elements fails closed.
        let mut too_many_planes = String::from(
            "<VisualizationInfo><PerspectiveCamera><CameraViewPoint><X>1</X><Y>1</Y><Z>1</Z></CameraViewPoint><CameraDirection><X>-1</X><Y>0</Y><Z>0</Z></CameraDirection><CameraUpVector><X>0</X><Y>0</Y><Z>1</Z></CameraUpVector></PerspectiveCamera><ClippingPlanes>",
        );
        for _ in 0..65 {
            too_many_planes.push_str("<ClippingPlane><Location><X>0</X><Y>0</Y><Z>0</Z></Location><Direction><X>1</X><Y>1</Y><Z>0</Z></Direction></ClippingPlane>");
        }
        too_many_planes.push_str("</ClippingPlanes></VisualizationInfo>");
        let too_many_zip = write_zip_stored(&[
            ("bcf.version".to_string(), b"<Version VersionId=\"3.0\"/>".to_vec()),
            ("many/markup.bcf".to_string(), b"<Markup><Topic><Title>Many</Title><Description>D</Description></Topic></Markup>".to_vec()),
            ("many/viewpoint.bcfv".to_string(), too_many_planes.into_bytes()),
        ])
        .unwrap();
        assert!(matches!(admin.import_bcfzip("p7-dst", &too_many_zip).await, Err(WorkshareError::InvalidInput(_))));

        // Live HTTP GET /v1/projects/p7-src/bcf/export?version=4.0 returns HTTP 400 Bad Request.
        {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let req = format!(
                "GET /v1/projects/p7-src/bcf/export?version=4.0 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {admin_tok}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.unwrap();
            let resp_str = String::from_utf8_lossy(&resp);
            assert!(
                resp_str.starts_with("HTTP/1.1 400 "),
                "expected HTTP 400 Bad Request for ?version=4.0, got: {}",
                resp_str.lines().next().unwrap_or("")
            );
        }

        srv.abort();
    }

    #[tokio::test]
    async fn phase8_live_https_oidc_discovery_etag_304_and_zero_downtime_key_rotation_e2e() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::RwLock;

        use crate::auth::AuthConfig;
        use crate::client::WorkshareClient;
        use crate::oidc_discovery::{
            JwksRefreshOutcome, OidcJwksRefresher, RemoteOidcSource, default_discovery_url_for_issuer, parse_cache_control_max_age,
        };
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;
        use crate::webhook_worker::WebhookTlsConfig;

        assert_eq!(
            default_discovery_url_for_issuer("https://idp.example.com/tenant/"),
            "https://idp.example.com/tenant/.well-known/openid-configuration"
        );
        assert_eq!(parse_cache_control_max_age("public, max-age=120, must-revalidate"), Some(120));
        assert_eq!(parse_cache_control_max_age("max-age=5"), Some(30)); // clamped to MIN_OIDC_REFRESH_SECS
        assert_eq!(parse_cache_control_max_age("max-age=999999"), Some(86_400)); // clamped to MAX_OIDC_REFRESH_SECS
        assert_eq!(parse_cache_control_max_age("no-cache"), None);

        // Generate two ES256 keypairs (kid-1 -> rotated kid-2).
        let rng = SystemRandom::new();
        let pkcs8_1 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp1 = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_1.as_ref(), &rng).unwrap();
        let pkcs8_2 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp2 = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_2.as_ref(), &rng).unwrap();

        let make_es_jwk = |kp: &EcdsaKeyPair, kid: &str| {
            let pub_bytes = kp.public_key().as_ref();
            serde_json::json!({
                "kty": "EC",
                "crv": "P-256",
                "use": "sig",
                "alg": "ES256",
                "kid": kid,
                "x": URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]),
                "y": URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]),
            })
        };
        let sign_es256 = |kp: &EcdsaKeyPair, kid: &str, claims: serde_json::Value| -> String {
            let hdr = serde_json::json!({ "alg": "ES256", "typ": "JWT", "kid": kid });
            let h_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&hdr).unwrap());
            let c_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
            let input = format!("{h_b64}.{c_b64}");
            let sig = kp.sign(&rng, input.as_bytes()).unwrap();
            format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
        };

        let jwks_v1 = serde_json::json!({ "keys": [make_es_jwk(&kp1, "k1")] }).to_string();
        let jwks_v2 = serde_json::json!({ "keys": [make_es_jwk(&kp2, "k2")] }).to_string();

        // Self-signed TLS cert for 127.0.0.1 mock OIDC IdP.
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let cert_der = cert.cert.der().to_vec();
        let key_der = cert.key_pair.serialize_der();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(cert_der.clone())],
                rustls_pki_types::PrivateKeyDer::Pkcs8(rustls_pki_types::PrivatePkcs8KeyDer::from(key_der)),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls_server_cfg));

        let idp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let idp_addr = idp_listener.local_addr().unwrap();
        let issuer = format!("https://127.0.0.1:{}", idp_addr.port());
        let discovery_url = default_discovery_url_for_issuer(&issuer);
        let jwks_url = format!("{issuer}/jwks.json");

        // Shared mutable mock IdP state: (etag, jwks_body, fail_mode).
        let idp_state = Arc::new(RwLock::new((String::from("\"etag-v1\""), jwks_v1.clone(), false)));
        let jwks_fetches = Arc::new(AtomicUsize::new(0));
        let idp_state_srv = idp_state.clone();
        let jwks_fetches_srv = jwks_fetches.clone();
        let issuer_srv = issuer.clone();
        let jwks_url_srv = jwks_url.clone();

        let idp_srv = tokio::spawn(async move {
            while let Ok((tcp, _)) = idp_listener.accept().await {
                let acc = acceptor.clone();
                let st = idp_state_srv.clone();
                let fetches = jwks_fetches_srv.clone();
                let iss = issuer_srv.clone();
                let jurl = jwks_url_srv.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acc.accept(tcp).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 4096];
                    let n = tls.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                    let inm = req.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("if-none-match").then(|| v.trim().to_string())
                    });

                    let response = if path == "/.well-known/openid-configuration" {
                        let body = serde_json::json!({ "issuer": iss, "jwks_uri": jurl }).to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    } else if path == "/jwks.json" {
                        fetches.fetch_add(1, Ordering::SeqCst);
                        let (etag, body, fail_500) = st.read().await.clone();
                        if fail_500 {
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom".to_string()
                        } else if inm.as_deref() == Some(etag.as_str()) {
                            format!("HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nCache-Control: max-age=180\r\nConnection: close\r\n\r\n")
                        } else {
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: {etag}\r\nCache-Control: max-age=180\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                        }
                    } else {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                    };
                    let _ = tls.write_all(response.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("p8.db")).unwrap();
        let auth = AuthConfig::new(b"phase8-super-secret-jwt-key-32bytes!".to_vec()).unwrap();
        let auth_clone = auth.clone();
        let state = WorkshareServerState::new(store, auth);

        let tls_cfg = WebhookTlsConfig::with_custom_root_ca_der(cert_der.clone()).unwrap();
        let mut refresher = OidcJwksRefresher::new(
            RemoteOidcSource {
                issuer: issuer.clone(),
                audience: "revcraft-app".to_string(),
                user_claim: Some("email".to_string()),
                discovery_url: Some(discovery_url.clone()),
                jwks_url: None,
                refresh_interval_s: 300,
                allow_loopback_http: true,
                tls_config: Some(tls_cfg),
            },
            state.auth.clone(),
        )
        .unwrap();

        // 1. Initial bootstrap discovers jwks_uri and loads k1.
        let boot = refresher.bootstrap().await.unwrap();
        assert_eq!(
            boot,
            JwksRefreshOutcome::Updated {
                jwks_url: jwks_url.clone(),
                key_count: 1,
                etag: Some("\"etag-v1\"".to_string()),
                cache_max_age_s: Some(180),
            }
        );
        assert_eq!(state.auth.oidc_provider_kids(&issuer), vec!["k1".to_string()]);
        assert_eq!(refresher.next_refresh_delay(Some(&boot)), std::time::Duration::from_secs(180));

        // 2. Second refresh with unchanged ETag returns NotModified (304).
        let not_mod = refresher.refresh_once().await.unwrap();
        assert_eq!(
            not_mod,
            JwksRefreshOutcome::NotModified {
                jwks_url: jwks_url.clone(),
                etag: Some("\"etag-v1\"".to_string()),
                cache_max_age_s: Some(180),
            }
        );

        // Start live Axum HTTP server sharing `state.auth`.
        let app = build_router(state.clone());
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let http_srv = tokio::spawn(async move {
            axum::serve(http_listener, app).await.unwrap();
        });

        let now_s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let tok_k1 = sign_es256(
            &kp1,
            "k1",
            serde_json::json!({
                "iss": issuer,
                "aud": "revcraft-app",
                "sub": "oid-alice",
                "email": "alice@studio.test",
                "iat": now_s - 5,
                "exp": now_s + 600
            }),
        );
        let tok_k2 = sign_es256(
            &kp2,
            "k2",
            serde_json::json!({
                "iss": issuer,
                "aud": "revcraft-app",
                "sub": "oid-alice",
                "email": "alice@studio.test",
                "iat": now_s - 5,
                "exp": now_s + 600
            }),
        );

        // Live server accepts tok_k1 and rejects tok_k2 before rotation.
        let client_k1 = WorkshareClient::new(format!("http://{http_addr}"), tok_k1.clone()).unwrap();
        let client_k2 = WorkshareClient::new(format!("http://{http_addr}"), tok_k2.clone()).unwrap();
        client_k1.create_project("p8-proj", "Phase 8 OIDC Project", &[]).await.unwrap();
        assert!(matches!(client_k2.list_revisions("p8-proj", None, 10).await, Err(WorkshareError::Unauthenticated(_))));

        // 3. Transient IdP 500 during refresh fails cleanly AND preserves k1 in live server!
        idp_state.write().await.2 = true;
        assert!(refresher.refresh_once().await.is_err());
        assert_eq!(state.auth.oidc_provider_kids(&issuer), vec!["k1".to_string()]);
        assert!(client_k1.list_revisions("p8-proj", None, 10).await.unwrap().is_empty());

        // 4. Rotate IdP to k2 + new ETag; live server immediately accepts tok_k2 and rejects tok_k1 with zero restart!
        {
            let mut w = idp_state.write().await;
            w.0 = "\"etag-v2\"".to_string();
            w.1 = jwks_v2;
            w.2 = false;
        }
        let rotated = refresher.refresh_once().await.unwrap();
        assert_eq!(
            rotated,
            JwksRefreshOutcome::Updated {
                jwks_url: jwks_url.clone(),
                key_count: 1,
                etag: Some("\"etag-v2\"".to_string()),
                cache_max_age_s: Some(180),
            }
        );
        assert_eq!(state.auth.oidc_provider_kids(&issuer), vec!["k2".to_string()]);
        // Cloned AuthConfig instances share the same underlying RwLock map and observe live rotations.
        assert_eq!(auth_clone.oidc_provider_kids(&issuer), vec!["k2".to_string()]);
        assert!(client_k2.list_revisions("p8-proj", None, 10).await.unwrap().is_empty());
        assert!(matches!(client_k1.list_revisions("p8-proj", None, 10).await, Err(WorkshareError::Unauthenticated(_))));
        assert!(jwks_fetches.load(Ordering::SeqCst) >= 4);

        // Verify background refresh task shuts down cleanly on watch signal.
        let (tx, rx) = tokio::sync::watch::channel(false);
        let handle = refresher.spawn_background_refresh(rx);
        tx.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), handle).await.unwrap().unwrap();

        // 5. Direct `jwks_url` mode (without discovery_url) bootstraps, caches ETag -> 304, and exits cleanly when shutdown sender is dropped.
        let direct_auth = Arc::new(AuthConfig::new(b"phase8-direct-jwks-jwt-key-32bytes!!".to_vec()).unwrap());
        let direct_tls = WebhookTlsConfig::with_custom_root_ca_der(cert_der).unwrap();
        let mut direct_refresher = OidcJwksRefresher::new(
            RemoteOidcSource {
                issuer: issuer.clone(),
                audience: "revcraft-app".to_string(),
                user_claim: Some("email".to_string()),
                discovery_url: None,
                jwks_url: Some(jwks_url.clone()),
                refresh_interval_s: 300,
                allow_loopback_http: true,
                tls_config: Some(direct_tls),
            },
            direct_auth.clone(),
        )
        .unwrap();
        let direct_boot = direct_refresher.bootstrap().await.unwrap();
        assert_eq!(
            direct_boot,
            JwksRefreshOutcome::Updated {
                jwks_url: jwks_url.clone(),
                key_count: 1,
                etag: Some("\"etag-v2\"".to_string()),
                cache_max_age_s: Some(180),
            }
        );
        assert_eq!(direct_auth.oidc_provider_kids(&issuer), vec!["k2".to_string()]);
        let direct_not_mod = direct_refresher.refresh_once().await.unwrap();
        assert_eq!(
            direct_not_mod,
            JwksRefreshOutcome::NotModified {
                jwks_url: jwks_url.clone(),
                etag: Some("\"etag-v2\"".to_string()),
                cache_max_age_s: Some(180),
            }
        );
        let (tx2, rx2) = tokio::sync::watch::channel(false);
        let handle2 = direct_refresher.spawn_background_refresh(rx2);
        drop(tx2);
        tokio::time::timeout(std::time::Duration::from_secs(2), handle2).await.unwrap().unwrap();

        http_srv.abort();
        idp_srv.abort();
    }

    #[tokio::test]
    async fn phase8_oidc_discovery_adversarial_issuer_ssrf_redirect_tls_and_size_caps() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        use crate::auth::AuthConfig;
        use crate::oidc_discovery::{MAX_OIDC_RESPONSE_BYTES, OidcJwksRefresher, RemoteOidcSource, discover_oidc_document};
        use crate::webhook_worker::WebhookTlsConfig;

        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let cert_der = cert.cert.der().to_vec();
        let key_der = cert.key_pair.serialize_der();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(cert_der.clone())],
                rustls_pki_types::PrivateKeyDer::Pkcs8(rustls_pki_types::PrivatePkcs8KeyDer::from(key_der)),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls_server_cfg));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("https://127.0.0.1:{}", addr.port());
        let base_srv = base.clone();

        let srv = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acc = acceptor.clone();
                let b = base_srv.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acc.accept(tcp).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 4096];
                    let n = tls.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                    let resp = match path {
                        "/bad-issuer" => {
                            let body = serde_json::json!({
                                "issuer": "https://evil-idp.example",
                                "jwks_uri": format!("{b}/keys")
                            })
                            .to_string();
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body)
                        }
                        "/ssrf-jwks" => {
                            let body = serde_json::json!({
                                "issuer": b,
                                "jwks_uri": "http://169.254.169.254/latest/meta-data"
                            })
                            .to_string();
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body)
                        }
                        "/redirect" => {
                            "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_string()
                        }
                        "/oversized" => {
                            let big = "a".repeat(MAX_OIDC_RESPONSE_BYTES + 128);
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", big.len(), big)
                        }
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    };
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });

        let tls_cfg = WebhookTlsConfig::with_custom_root_ca_der(cert_der).unwrap();

        // 1. Issuer mismatch in discovery document fails closed (RFC 8414 mix-up defense).
        let err_iss = discover_oidc_document(&format!("{base}/bad-issuer"), &base, true, Some(tls_cfg.clone())).await.unwrap_err();
        assert!(matches!(&err_iss, WorkshareError::InvalidInput(m) if m.contains("issuer mismatch")), "got {err_iss:?}");

        // 2. SSRF metadata IP in discovered jwks_uri fails closed.
        let err_ssrf = discover_oidc_document(&format!("{base}/ssrf-jwks"), &base, true, Some(tls_cfg.clone())).await.unwrap_err();
        assert!(matches!(err_ssrf, WorkshareError::InvalidInput(_)), "got {err_ssrf:?}");

        // 3. HTTP 302 redirect fails closed (no redirect following).
        let err_redir = discover_oidc_document(&format!("{base}/redirect"), &base, true, Some(tls_cfg.clone())).await.unwrap_err();
        assert!(matches!(&err_redir, WorkshareError::InvalidInput(m) if m.contains("redirect")), "got {err_redir:?}");

        // 4. Oversized response (> 512 KiB) fails closed.
        let err_big = discover_oidc_document(&format!("{base}/oversized"), &base, true, Some(tls_cfg.clone())).await.unwrap_err();
        assert!(matches!(&err_big, WorkshareError::InvalidInput(m) if m.contains("byte limit")), "got {err_big:?}");

        // 5. Untrusted TLS certificate (default webpki roots vs self-signed cert) fails closed.
        let err_tls = discover_oidc_document(&format!("{base}/bad-issuer"), &base, true, None).await.unwrap_err();
        assert!(matches!(&err_tls, WorkshareError::Persistence(m) if m.contains("TLS handshake failed")), "got {err_tls:?}");

        // 6. Loopback SSRF rejected when allow_loopback_http == false.
        let auth = Arc::new(AuthConfig::new(b"phase8-super-secret-jwt-key-32bytes!".to_vec()).unwrap());
        assert!(
            OidcJwksRefresher::new(
                RemoteOidcSource {
                    issuer: base.clone(),
                    audience: "app".to_string(),
                    user_claim: None,
                    discovery_url: Some(format!("{base}/.well-known/openid-configuration")),
                    jwks_url: None,
                    refresh_interval_s: 300,
                    allow_loopback_http: false,
                    tls_config: Some(tls_cfg.clone()),
                },
                auth.clone(),
            )
            .is_err()
        );

        // 7. Conflicting discovery_url + jwks_url and invalid refresh interval fail closed.
        assert!(
            OidcJwksRefresher::new(
                RemoteOidcSource {
                    issuer: "https://idp.example".to_string(),
                    audience: "app".to_string(),
                    user_claim: None,
                    discovery_url: Some("https://idp.example/.well-known/openid-configuration".to_string()),
                    jwks_url: Some("https://idp.example/keys".to_string()),
                    refresh_interval_s: 300,
                    allow_loopback_http: false,
                    tls_config: None,
                },
                auth.clone(),
            )
            .is_err()
        );
        assert!(
            OidcJwksRefresher::new(
                RemoteOidcSource {
                    issuer: "https://idp.example".to_string(),
                    audience: "app".to_string(),
                    user_claim: None,
                    discovery_url: Some("https://idp.example/.well-known/openid-configuration".to_string()),
                    jwks_url: None,
                    refresh_interval_s: 5,
                    allow_loopback_http: false,
                    tls_config: None,
                },
                auth.clone(),
            )
            .is_err()
        );
        // 8. Reserved local issuer rejected eagerly at OidcJwksRefresher::new().
        assert!(
            OidcJwksRefresher::new(
                RemoteOidcSource {
                    issuer: "revcraft-cloud-workshare".to_string(),
                    audience: "app".to_string(),
                    user_claim: None,
                    discovery_url: None,
                    jwks_url: Some("https://idp.example/keys".to_string()),
                    refresh_interval_s: 300,
                    allow_loopback_http: false,
                    tls_config: None,
                },
                auth,
            )
            .is_err()
        );

        srv.abort();
    }

    #[test]
    fn phase9_clash_matrix_transmittals_presence_and_adversarial_validation() {
        use crate::phase6::{CreateSubmittalInput, ReviewSubmittalInput, SubmittalReviewDecision};
        use crate::phase9::{
            ClashTriageStatus, CreateClashExclusionRuleInput, CreateTransmittalInput, HeartbeatPresenceInput, SetClashTriageInput,
        };

        let mut hub = CentralHub::new_in_memory();
        hub.create_project("p9-tower", "Tower P9", "admin", 1000).unwrap();
        hub.set_member_role("p9-tower", "admin", "coord", Role::Editor).unwrap();
        hub.set_member_role("p9-tower", "admin", "rev", Role::Reviewer).unwrap();
        hub.set_member_role("p9-tower", "admin", "client_v", Role::Viewer).unwrap();
        hub.set_member_role("p9-tower", "admin", "other_v", Role::Viewer).unwrap();

        // Sync 3 elements across Architecture, Structure, MEP that mutually overlap.
        hub.borrow_workset("p9-tower", "coord", "Architecture", 1000, 600).unwrap();
        hub.borrow_workset("p9-tower", "coord", "Structure", 1000, 600).unwrap();
        hub.borrow_workset("p9-tower", "coord", "MEP", 1000, 600).unwrap();

        let mk_box = |id: &str, cat: &str, ws: &str, min: [f64; 3], max: [f64; 3]| {
            let mut props = BTreeMap::new();
            props.insert("bbox_min".to_string(), serde_json::json!(min));
            props.insert("bbox_max".to_string(), serde_json::json!(max));
            DeltaOp::Upsert { id: id.to_string(), category: cat.to_string(), workset: ws.to_string(), properties: props }
        };
        hub.sync_delta(
            "p9-tower",
            "coord",
            0,
            "seed 3 overlapping elements",
            vec![
                mk_box("wall-1", "Wall", "Architecture", [0.0, 0.0, 0.0], [2.0, 2.0, 3.0]),
                mk_box("beam-1", "StructuralFraming", "Structure", [0.5, 0.5, 0.5], [2.5, 2.5, 2.5]),
                mk_box("duct-1", "Duct", "MEP", [1.0, 1.0, 1.0], [3.0, 3.0, 2.0]),
            ],
            &BTreeMap::new(),
            1001,
        )
        .unwrap();

        // 1. Clash Matrix baseline: 3 pairwise clashes (Arch-Struct, Arch-MEP, Struct-MEP).
        let m0 = hub.compute_clash_matrix("p9-tower", "rev", 0.0).unwrap();
        assert_eq!(m0.total_clashes, 3);
        assert_eq!(m0.excluded_pairs_count, 0);
        assert!(!m0.truncated);
        assert_eq!(m0.triage_counts.get(&ClashTriageStatus::New), Some(&3));
        // Viewer & non-member cannot read live clash matrix, rules, or presence, or triage/create transmittals.
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "client_v", 0.0), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "outsider", 0.0), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.list_clash_exclusion_rules("p9-tower", "client_v"), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(hub.list_presence("p9-tower", "client_v", 1005), Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(
            hub.set_clash_triage(
                "p9-tower",
                "client_v",
                SetClashTriageInput { fingerprint: "beam-1::duct-1".to_string(), status: ClashTriageStatus::Active, note: String::new() },
                1005,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        // Invalid tolerances rejected (negative, NaN, Inf, > MAX_CLASH_TOLERANCE_M).
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "rev", -0.1), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "rev", f64::NAN), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "rev", f64::INFINITY), Err(WorkshareError::InvalidInput(_))));
        assert!(matches!(hub.compute_clash_matrix("p9-tower", "rev", 10.1), Err(WorkshareError::InvalidInput(_))));

        // 2. Add category-pair exclusion rule (Wall vs StructuralFraming) -> suppresses 1 pair.
        let rule = hub
            .add_clash_exclusion_rule(
                "p9-tower",
                "coord",
                CreateClashExclusionRuleInput {
                    workset_a: None,
                    workset_b: None,
                    category_a: Some("Wall".to_string()),
                    category_b: Some("StructuralFraming".to_string()),
                    reason: "Architectural drywall finishes wrap structural beams".to_string(),
                },
                1010,
            )
            .unwrap();
        assert_eq!(hub.list_clash_exclusion_rules("p9-tower", "rev").unwrap().len(), 1);
        let m1 = hub.compute_clash_matrix("p9-tower", "rev", 0.0).unwrap();
        assert_eq!(m1.total_clashes, 2);
        assert_eq!(m1.excluded_pairs_count, 1);

        // Adversarial rule checks: duplicate canonical rule, empty rule, half-specified pair, same workset, Reviewer/Viewer forbidden.
        assert!(matches!(
            hub.add_clash_exclusion_rule(
                "p9-tower",
                "coord",
                CreateClashExclusionRuleInput {
                    workset_a: None,
                    workset_b: None,
                    category_a: Some("StructuralFraming".to_string()),
                    category_b: Some("Wall".to_string()),
                    reason: "Duplicate reversed category pair".to_string(),
                },
                1011,
            ),
            Err(WorkshareError::Conflict(_))
        ));
        assert!(matches!(
            hub.add_clash_exclusion_rule(
                "p9-tower",
                "coord",
                CreateClashExclusionRuleInput {
                    workset_a: Some("Architecture".to_string()),
                    workset_b: Some("Architecture".to_string()),
                    category_a: None,
                    category_b: None,
                    reason: "same workset".to_string(),
                },
                1011,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.add_clash_exclusion_rule(
                "p9-tower",
                "coord",
                CreateClashExclusionRuleInput {
                    workset_a: Some("Architecture".to_string()),
                    workset_b: None,
                    category_a: None,
                    category_b: None,
                    reason: "half-specified".to_string(),
                },
                1011,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.delete_clash_exclusion_rule("p9-tower", "client_v", &rule.id, 1011),
            Err(WorkshareError::Unauthorized { .. })
        ));
        assert!(matches!(hub.delete_clash_exclusion_rule("p9-tower", "coord", "CXR-99999", 1011), Err(WorkshareError::NotFound(_))));
        assert!(matches!(
            hub.add_clash_exclusion_rule(
                "p9-tower",
                "coord",
                CreateClashExclusionRuleInput {
                    workset_a: None,
                    workset_b: None,
                    category_a: None,
                    category_b: None,
                    reason: "empty".to_string(),
                },
                1011,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.add_clash_exclusion_rule(
                "p9-tower",
                "rev",
                CreateClashExclusionRuleInput {
                    workset_a: Some("Architecture".to_string()),
                    workset_b: Some("MEP".to_string()),
                    category_a: None,
                    category_b: None,
                    reason: "reviewer forbidden".to_string(),
                },
                1011,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));

        // 3. Triage clash `beam-1::duct-1` (even when passed reversed as `duct-1::beam-1` -> canonicalized).
        let triage = hub
            .set_clash_triage(
                "p9-tower",
                "rev",
                SetClashTriageInput {
                    fingerprint: "duct-1::beam-1".to_string(),
                    status: ClashTriageStatus::NotAnIssue,
                    note: "Approved sleeve penetration".to_string(),
                },
                1020,
            )
            .unwrap();
        assert_eq!(triage.fingerprint, "beam-1::duct-1");
        let m2 = hub.compute_clash_matrix("p9-tower", "rev", 0.0).unwrap();
        assert_eq!(m2.triage_counts.get(&ClashTriageStatus::NotAnIssue), Some(&1));
        assert_eq!(m2.triage_counts.get(&ClashTriageStatus::New), Some(&1));
        let mep_struct_cell = m2.cells.iter().find(|c| c.workset_a == "MEP" && c.workset_b == "Structure").unwrap();
        assert_eq!(mep_struct_cell.total_clashes, 1);
        assert_eq!(mep_struct_cell.active_clashes, 0);
        assert_eq!(mep_struct_cell.resolved_or_ignored_clashes, 1);
        // Invalid fingerprint rejected.
        assert!(matches!(
            hub.set_clash_triage(
                "p9-tower",
                "rev",
                SetClashTriageInput { fingerprint: "bad-fp".to_string(), status: ClashTriageStatus::Active, note: String::new() },
                1021,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Delete exclusion rule -> back to 3 clashes.
        hub.delete_clash_exclusion_rule("p9-tower", "coord", &rule.id, 1025).unwrap();
        assert_eq!(hub.compute_clash_matrix("p9-tower", "rev", 0.0).unwrap().total_clashes, 3);

        // 4. ISO 19650 Formal Transmittals: publish snapshot + submittal.
        hub.publish_snapshot("p9-tower", "admin", "IFC-100", "Issued for Construction", 1030).unwrap();
        let sub = hub
            .create_submittal(
                "p9-tower",
                "coord",
                CreateSubmittalInput {
                    title: "MEP Coordination Set".to_string(),
                    description: "Level 1-3".to_string(),
                    discipline: "MEP".to_string(),
                    suitability_code: "S3".to_string(),
                    snapshot_tag: Some("IFC-100".to_string()),
                    artifact_ids: vec![],
                    required_approvers: vec!["rev".to_string()],
                    submit_for_review: true,
                },
                1031,
            )
            .unwrap();
        // Cannot transmit a Shared (un-published) submittal!
        assert!(matches!(
            hub.create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "Premature Issue".to_string(),
                    cover_note: String::new(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec![],
                    submittal_ids: vec![sub.id.clone()],
                    artifact_ids: vec![],
                    recipients: vec!["client_v".to_string()],
                },
                1032,
            ),
            Err(WorkshareError::Conflict(_))
        ));
        // Approve & publish submittal, then create transmittal.
        hub.review_submittal(
            "p9-tower",
            "rev",
            &sub.id,
            ReviewSubmittalInput { decision: SubmittalReviewDecision::Approved, comment: "LGTM".to_string() },
            1033,
        )
        .unwrap();
        hub.publish_submittal("p9-tower", "admin", &sub.id, 1034).unwrap();

        // Non-member recipient, Editor/Viewer create_transmittal, invalid purpose, missing artifact/snapshot/submittal, and Wip submittal rejected.
        let wip_sub = hub
            .create_submittal(
                "p9-tower",
                "coord",
                CreateSubmittalInput {
                    title: "WIP Draft".to_string(),
                    description: String::new(),
                    discipline: "Architecture".to_string(),
                    suitability_code: "S0".to_string(),
                    snapshot_tag: None,
                    artifact_ids: vec![],
                    required_approvers: vec!["rev".to_string()],
                    submit_for_review: false,
                },
                1034,
            )
            .unwrap();
        assert!(matches!(
            hub.create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "WIP Rejected".to_string(),
                    cover_note: String::new(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec![],
                    submittal_ids: vec![wip_sub.id.clone()],
                    artifact_ids: vec![],
                    recipients: vec!["client_v".to_string()],
                },
                1035,
            ),
            Err(WorkshareError::Conflict(_))
        ));
        assert!(matches!(
            hub.create_transmittal(
                "p9-tower",
                "coord",
                CreateTransmittalInput {
                    title: "Editor Forbidden".to_string(),
                    cover_note: String::new(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec!["IFC-100".to_string()],
                    submittal_ids: vec![],
                    artifact_ids: vec![],
                    recipients: vec!["client_v".to_string()],
                },
                1035,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        assert!(matches!(
            hub.create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "Missing Art".to_string(),
                    cover_note: String::new(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec![],
                    submittal_ids: vec![],
                    artifact_ids: vec!["ART-MISSING".to_string()],
                    recipients: vec!["client_v".to_string()],
                },
                1035,
            ),
            Err(WorkshareError::NotFound(_))
        ));
        assert!(matches!(
            hub.create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "Bad Rcpt".to_string(),
                    cover_note: String::new(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec!["IFC-100".to_string()],
                    submittal_ids: vec![],
                    artifact_ids: vec![],
                    recipients: vec!["ghost".to_string()],
                },
                1035,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));

        // Attach a PDF artifact and bundle snapshot + published submittal + artifact into transmittal.
        let art = hub
            .attach_artifact(
                "p9-tower",
                "coord",
                crate::phase5::AttachArtifactInput {
                    name: "IFC-100-Cover.pdf".to_string(),
                    kind: crate::phase5::ArtifactKind::Pdf,
                    snapshot_tag: Some("IFC-100".to_string()),
                    package_id: None,
                },
                crate::blob_store::sha256_hex(b"%PDF-1.7\n%%EOF\n"),
                15,
                1038,
            )
            .unwrap();

        let trn = hub
            .create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "IFC-100 Formal Issue".to_string(),
                    cover_note: "For construction execution".to_string(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec!["IFC-100".to_string()],
                    submittal_ids: vec![sub.id.clone()],
                    artifact_ids: vec![art.id.clone()],
                    recipients: vec!["client_v".to_string()],
                },
                1040,
            )
            .unwrap();
        assert_eq!(trn.manifest_sha256.len(), 64);
        assert_eq!(trn.artifact_ids, vec![art.id.clone()]);
        // Different cover_note produces a distinct manifest_sha256 (tamper-evident cover instructions).
        let trn_alt_cover = hub
            .create_transmittal(
                "p9-tower",
                "admin",
                CreateTransmittalInput {
                    title: "IFC-100 Formal Issue".to_string(),
                    cover_note: "Revised cover note".to_string(),
                    purpose_code: "A1".to_string(),
                    snapshot_tags: vec!["IFC-100".to_string()],
                    submittal_ids: vec![sub.id.clone()],
                    artifact_ids: vec![art.id.clone()],
                    recipients: vec!["client_v".to_string()],
                },
                1040,
            )
            .unwrap();
        assert_ne!(trn.manifest_sha256, trn_alt_cover.manifest_sha256);
        // Viewer `client_v` sees both addressed transmittals; unaddressed Viewer `other_v` sees 0.
        assert_eq!(hub.list_transmittals("p9-tower", "client_v").unwrap().len(), 2);
        assert_eq!(hub.list_transmittals("p9-tower", "other_v").unwrap().len(), 0);
        // Unaddressed Viewer cannot acknowledge.
        assert!(matches!(
            hub.acknowledge_transmittal("p9-tower", "other_v", &trn.id, "nope", 1041),
            Err(WorkshareError::Unauthorized { .. })
        ));
        // Addressed Viewer acknowledges receipt.
        let acked = hub.acknowledge_transmittal("p9-tower", "client_v", &trn.id, "Received IFC-100", 1045).unwrap();
        assert!(acked.acknowledgments.contains_key("client_v"));

        // 5. Live Presence heartbeats & TTL expiry pruning.
        let p1 = hub
            .heartbeat_presence(
                "p9-tower",
                "coord",
                HeartbeatPresenceInput {
                    active_workset: Some("MEP".to_string()),
                    active_view: Some("Level 1 Plan".to_string()),
                    ttl_s: 30,
                },
                1050,
            )
            .unwrap();
        assert_eq!(p1.len(), 1);
        // Out-of-bounds TTL (< 10 and > 600), Viewer heartbeat, and unknown workset rejected.
        assert!(matches!(
            hub.heartbeat_presence(
                "p9-tower",
                "coord",
                HeartbeatPresenceInput { active_workset: None, active_view: None, ttl_s: 5 },
                1051,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.heartbeat_presence(
                "p9-tower",
                "coord",
                HeartbeatPresenceInput { active_workset: None, active_view: None, ttl_s: 601 },
                1051,
            ),
            Err(WorkshareError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.heartbeat_presence(
                "p9-tower",
                "client_v",
                HeartbeatPresenceInput { active_workset: None, active_view: None, ttl_s: 60 },
                1051,
            ),
            Err(WorkshareError::Unauthorized { .. })
        ));
        assert!(matches!(
            hub.heartbeat_presence(
                "p9-tower",
                "coord",
                HeartbeatPresenceInput { active_workset: Some("UnknownWS".to_string()), active_view: None, ttl_s: 60 },
                1051,
            ),
            Err(WorkshareError::WorksetNotFound(_))
        ));
        // At t=1085 (past 1050+30), coord's presence is pruned.
        assert!(hub.list_presence("p9-tower", "rev", 1085).unwrap().is_empty());

        // 6. Verify SHA-256 audit chain integrity across all Phase 9 mutations.
        let report = hub.verify_audit_chain("p9-tower", "admin").unwrap();
        assert!(report.valid);
        assert!(report.entry_count >= 6);
    }

    #[tokio::test]
    async fn phase9_http_e2e_clash_matrix_transmittals_presence_and_prometheus_metrics() {
        use crate::auth::AuthConfig;
        use crate::client::WorkshareClient;
        use crate::phase9::{
            ClashTriageStatus, CreateClashExclusionRuleInput, CreateTransmittalInput, HeartbeatPresenceInput, SetClashTriageInput,
        };
        use crate::server::{WorkshareServerState, build_router};
        use crate::sqlite_store::SqliteWorkshareStore;

        let dir = std::env::temp_dir().join(format!("revcraft_phase9_http_e2e_{}_{}", std::process::id(), 9991));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("p9.db");
        let store = SqliteWorkshareStore::open(&db).unwrap();
        let auth = AuthConfig::new("phase9-super-secret-jwt-key-at-least-32-bytes!").unwrap();
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let admin_tok = auth.issue_jwt("admin", 3600, now_s, None).unwrap();
        let scoped_admin_tok = auth.issue_jwt("admin", 3600, now_s, Some(vec!["p9-http".to_string()])).unwrap();
        let viewer_tok = auth.issue_jwt("client_v", 3600, now_s, None).unwrap();

        let state = WorkshareServerState::new(store, auth);
        let router = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let base = format!("http://{addr}");
        let admin = WorkshareClient::new(&base, &admin_tok).unwrap();
        let scoped_admin = WorkshareClient::new(&base, &scoped_admin_tok).unwrap();
        let viewer = WorkshareClient::new(&base, &viewer_tok).unwrap();

        admin.create_project("p9-http", "P9 HTTP Tower", &["Architecture", "MEP"]).await.unwrap();
        admin.set_member_role("p9-http", "client_v", Role::Viewer).await.unwrap();
        admin.borrow_workset("p9-http", "Architecture", 600).await.unwrap();
        admin.borrow_workset("p9-http", "MEP", 600).await.unwrap();

        let mut p1 = BTreeMap::new();
        p1.insert("bbox_min".to_string(), serde_json::json!([0.0, 0.0, 0.0]));
        p1.insert("bbox_max".to_string(), serde_json::json!([2.0, 2.0, 2.0]));
        let mut p2 = BTreeMap::new();
        p2.insert("bbox_min".to_string(), serde_json::json!([1.0, 1.0, 1.0]));
        p2.insert("bbox_max".to_string(), serde_json::json!([3.0, 3.0, 3.0]));
        admin
            .sync_delta(
                "p9-http",
                0,
                vec![
                    DeltaOp::Upsert {
                        id: "w1".to_string(),
                        category: "Wall".to_string(),
                        workset: "Architecture".to_string(),
                        properties: p1,
                    },
                    DeltaOp::Upsert { id: "d1".to_string(), category: "Duct".to_string(), workset: "MEP".to_string(), properties: p2 },
                ],
                BTreeMap::new(),
                "seed clash",
            )
            .await
            .unwrap();

        // Clash matrix + triage + exclusion rule over HTTP (plus HTTP 400/403/409 error mapping).
        let m0 = admin.compute_clash_matrix("p9-http", 0.0).await.unwrap();
        assert_eq!(m0.total_clashes, 1);
        assert!(!m0.truncated);
        assert!(matches!(viewer.compute_clash_matrix("p9-http", 0.0).await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(admin.compute_clash_matrix("p9-http", 10.5).await, Err(WorkshareError::InvalidInput(_))));
        let tri = admin
            .set_clash_triage(
                "p9-http",
                &SetClashTriageInput {
                    fingerprint: "w1::d1".to_string(),
                    status: ClashTriageStatus::Reviewed,
                    note: "Under MEP review".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(tri.fingerprint, "d1::w1");
        let rule = admin
            .add_clash_exclusion_rule(
                "p9-http",
                &CreateClashExclusionRuleInput {
                    workset_a: Some("Architecture".to_string()),
                    workset_b: Some("MEP".to_string()),
                    category_a: None,
                    category_b: None,
                    reason: "Temporary suppression".to_string(),
                },
            )
            .await
            .unwrap();
        // Duplicate rule over HTTP returns 409 Conflict.
        assert!(matches!(
            admin
                .add_clash_exclusion_rule(
                    "p9-http",
                    &CreateClashExclusionRuleInput {
                        workset_a: Some("MEP".to_string()),
                        workset_b: Some("Architecture".to_string()),
                        category_a: None,
                        category_b: None,
                        reason: "Duplicate".to_string(),
                    },
                )
                .await,
            Err(WorkshareError::Conflict(_))
        ));
        assert_eq!(admin.compute_clash_matrix("p9-http", 0.0).await.unwrap().total_clashes, 0);
        admin.delete_clash_exclusion_rule("p9-http", &rule.id).await.unwrap();
        assert_eq!(admin.compute_clash_matrix("p9-http", 0.0).await.unwrap().total_clashes, 1);
        // Keep one category rule persisted for SQLite reopen verification.
        let _persisted_rule = admin
            .add_clash_exclusion_rule(
                "p9-http",
                &CreateClashExclusionRuleInput {
                    workset_a: None,
                    workset_b: None,
                    category_a: Some("Furniture".to_string()),
                    category_b: Some("Floor".to_string()),
                    reason: "Furniture rests on floors".to_string(),
                },
            )
            .await
            .unwrap();

        // Transmittal create + viewer acknowledge over HTTP.
        admin.publish_snapshot("p9-http", "DD-90", "90% Design Development").await.unwrap();
        let trn = admin
            .create_transmittal(
                "p9-http",
                &CreateTransmittalInput {
                    title: "DD-90 Formal Transmittal".to_string(),
                    cover_note: "Client review package".to_string(),
                    purpose_code: "S3".to_string(),
                    snapshot_tags: vec!["DD-90".to_string()],
                    submittal_ids: vec![],
                    artifact_ids: vec![],
                    recipients: vec!["client_v".to_string()],
                },
            )
            .await
            .unwrap();
        let v_list = viewer.list_transmittals("p9-http").await.unwrap();
        assert_eq!(v_list.len(), 1);
        let acked = viewer.acknowledge_transmittal("p9-http", &trn.id, "Acknowledged DD-90").await.unwrap();
        assert!(acked.acknowledgments.contains_key("client_v"));

        // Presence heartbeat + list over HTTP.
        let pres = admin
            .heartbeat_presence(
                "p9-http",
                &HeartbeatPresenceInput {
                    active_workset: Some("Architecture".to_string()),
                    active_view: Some("3D Coordination".to_string()),
                    ttl_s: 120,
                },
            )
            .await
            .unwrap();
        assert_eq!(pres.len(), 1);
        assert_eq!(admin.list_presence("p9-http").await.unwrap().len(), 1);

        // Authenticated unscoped Admin Prometheus `/v1/metrics` scrape.
        let metrics = admin.get_prometheus_metrics().await.unwrap();
        assert!(metrics.contains("revcraft_projects_total 1\n"));
        assert!(metrics.contains("revcraft_active_leases_total 2\n"));
        assert!(metrics.contains("revcraft_transmittals_total 1\n"));
        assert!(metrics.contains("revcraft_active_presence_total 1\n"));
        assert!(metrics.contains("revcraft_webhook_deliveries{status=\"pending\"} 0\n"));
        assert!(metrics.contains("revcraft_oidc_providers_configured 0\n"));
        assert!(!metrics.contains("client_v"));
        // Project-scoped Admin token and non-Admin Viewer token rejected with 403 Forbidden.
        assert!(matches!(scoped_admin.get_prometheus_metrics().await, Err(WorkshareError::Unauthorized { .. })));
        assert!(matches!(viewer.get_prometheus_metrics().await, Err(WorkshareError::Unauthorized { .. })));
        // Unauthenticated `/v1/metrics` rejected with 401.
        let unauth_client = WorkshareClient::new(&base, "not-a-valid-jwt").unwrap();
        assert!(matches!(unauth_client.get_prometheus_metrics().await, Err(WorkshareError::Unauthenticated(_))));

        // Reopen SQLite and verify ALL Phase 9 state persisted cleanly (transmittals, rules, triages, presence, audit chain).
        srv.abort();
        let reopened = SqliteWorkshareStore::open(&db).unwrap();
        assert_eq!(reopened.list_transmittals("p9-http", "admin").unwrap().len(), 1);
        assert_eq!(reopened.list_clash_exclusion_rules("p9-http", "admin").unwrap().len(), 1);
        let reopened_matrix = reopened.compute_clash_matrix("p9-http", "admin", 0.0).unwrap();
        assert_eq!(reopened_matrix.triage_counts.get(&ClashTriageStatus::Reviewed), Some(&1));
        assert_eq!(reopened.list_presence("p9-http", "admin", now_s).unwrap().len(), 1);
        assert!(reopened.verify_audit_chain("p9-http", "admin").unwrap().valid);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
