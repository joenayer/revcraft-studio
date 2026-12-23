//! Multi-process SQLite WAL persistence backend for RevCraft Cloud Worksharing.
//!
//! All write mutations execute inside `BEGIN IMMEDIATE` transactions so concurrent
//! processes and threads serialize cleanly without mid-transaction `SQLITE_BUSY` deadlocks,
//! while delegating 100% of RBAC, workset lock-bypass, conflict resolution, and SHA-256
//! snapshot validation to the core `CentralHub` engine.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::phase4::{
    BorrowRequest, ClashCheckInput, ClashFinding, CoordinationIssue, CreateIssueInput, DeltaSyncPacket, DesignPackage, IssueComment,
    IssueStatus, SharePackageInput, TransitionIssueInput,
};
use crate::phase5::{
    AttachArtifactInput, AuditChainEntry, AuditChainReport, CreateWebhookInput, LinkModelInput, LinkedModelRef, ModelArtifact,
    WebhookSubscription,
};
use crate::{
    CentralHub, ConflictResolution, DeltaOp, ElementRecord, HostedProject, PublishSnapshot, RevisionEntry, Role, SnapshotDiff, SyncOutcome,
    WorksetLease, WorkshareError,
};

#[derive(Debug, Clone)]
pub struct SyncDeltaInput<'a> {
    pub project_id: &'a str,
    pub actor: &'a str,
    pub base_revision: u64,
    pub ops: Vec<DeltaOp>,
    pub resolutions: &'a std::collections::BTreeMap<String, ConflictResolution>,
    pub message: String,
    pub now_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditEvent {
    pub seq: i64,
    pub project_id: String,
    pub actor: String,
    pub event_type: String,
    pub detail: String,
    pub created_at_s: u64,
}

#[derive(Debug, Clone)]
pub struct SqliteWorkshareStore {
    db_path: PathBuf,
}

impl SqliteWorkshareStore {
    /// Opens or creates a SQLite WAL database at `path` and ensures schema + WAL pragmas.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, WorkshareError> {
        let db_path = path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| WorkshareError::Persistence(format!("create_dir_all failed: {e}")))?;
        }
        let store = Self { db_path };
        let conn = store.connect()?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| WorkshareError::Persistence(format!("sqlite WAL pragma failed: {e}")))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS projects (
                project_id TEXT PRIMARY KEY,
                version INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                updated_at_s INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS audit_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id TEXT NOT NULL REFERENCES projects(project_id),
                actor TEXT NOT NULL,
                event_type TEXT NOT NULL,
                detail TEXT NOT NULL,
                created_at_s INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_audit_project_seq ON audit_events(project_id, seq);
            CREATE TABLE IF NOT EXISTS snapshot_blobs (
                project_id TEXT NOT NULL REFERENCES projects(project_id),
                tag TEXT NOT NULL,
                blob_sha256 TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                created_at_s INTEGER NOT NULL,
                PRIMARY KEY (project_id, tag)
            );",
        )
        .map_err(|e| WorkshareError::Persistence(format!("sqlite schema init failed: {e}")))?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn connect(&self) -> Result<Connection, WorkshareError> {
        let conn = Connection::open(&self.db_path).map_err(|e| WorkshareError::Persistence(format!("sqlite open failed: {e}")))?;
        conn.busy_timeout(Duration::from_millis(5_000))
            .map_err(|e| WorkshareError::Persistence(format!("sqlite busy_timeout failed: {e}")))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| WorkshareError::Persistence(format!("sqlite synchronous pragma failed: {e}")))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| WorkshareError::Persistence(format!("sqlite foreign_keys pragma failed: {e}")))?;
        Ok(conn)
    }

    pub fn journal_mode(&self) -> Result<String, WorkshareError> {
        let conn = self.connect()?;
        conn.query_row("PRAGMA journal_mode;", [], |row| row.get::<_, String>(0))
            .map_err(|e| WorkshareError::Persistence(format!("sqlite journal_mode query failed: {e}")))
    }

    pub fn create_project(
        &self,
        project_id: impl Into<String>,
        name: impl Into<String>,
        creator: impl Into<String>,
        initial_worksets: &[&str],
        now_s: u64,
    ) -> Result<(), WorkshareError> {
        let project_id = project_id.into();
        let name = name.into();
        let creator = creator.into();
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;

        let exists: Option<i64> = tx
            .query_row("SELECT 1 FROM projects WHERE project_id = ?1", params![&project_id], |r| r.get(0))
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("project lookup failed: {e}")))?;
        if exists.is_some() {
            return Err(WorkshareError::ProjectAlreadyExists(project_id));
        }

        let mut hub = CentralHub::new_in_memory();
        hub.create_project(&project_id, &name, &creator, now_s)?;
        for ws in initial_worksets {
            let trimmed = ws.trim();
            if !trimmed.is_empty() && !hub.export_project(&project_id)?.worksets.contains_key(trimmed) {
                hub.create_workset(&project_id, &creator, trimmed)?;
            }
        }
        let project = hub.export_project(&project_id)?;
        let json = serde_json::to_string(project).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        tx.execute(
            "INSERT INTO projects(project_id, version, payload_json, updated_at_s) VALUES (?1, 1, ?2, ?3)",
            params![&project_id, &json, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert project failed: {e}")))?;
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, 'project_created', ?3, ?4)",
            params![&project_id, &creator, &name, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(())
    }

    fn mutate_project<T, F>(&self, project_id: &str, actor: &str, event_type: &str, now_s: u64, op: F) -> Result<T, WorkshareError>
    where
        F: FnOnce(&mut CentralHub) -> Result<(T, String), WorkshareError>,
    {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;

        let row: Option<(i64, String)> = tx
            .query_row("SELECT version, payload_json FROM projects WHERE project_id = ?1", params![project_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select project failed: {e}")))?;
        let (version, json) = row.ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let project: HostedProject = serde_json::from_str(&json).map_err(|e| WorkshareError::Persistence(e.to_string()))?;

        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        let (result, detail) = op(&mut hub)?;
        let updated = hub.export_project(project_id)?;
        let updated_json = serde_json::to_string(updated).map_err(|e| WorkshareError::Persistence(e.to_string()))?;

        let affected = tx
            .execute(
                "UPDATE projects SET version = ?1, payload_json = ?2, updated_at_s = ?3 WHERE project_id = ?4 AND version = ?5",
                params![version + 1, &updated_json, now_s as i64, project_id, version],
            )
            .map_err(|e| WorkshareError::Persistence(format!("update project failed: {e}")))?;
        if affected != 1 {
            return Err(WorkshareError::Persistence("optimistic version conflict".to_string()));
        }
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, actor, event_type, &detail, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(result)
    }

    pub fn set_member_role(
        &self,
        project_id: &str,
        actor: &str,
        target_user: impl Into<String>,
        role: Role,
        now_s: u64,
    ) -> Result<(), WorkshareError> {
        let target_user = target_user.into();
        self.mutate_project(project_id, actor, "member_role_set", now_s, |hub| {
            hub.set_member_role(project_id, actor, target_user.clone(), role)?;
            Ok(((), format!("{target_user}:{role:?}")))
        })
    }

    pub fn create_workset(&self, project_id: &str, actor: &str, workset_name: impl Into<String>, now_s: u64) -> Result<(), WorkshareError> {
        let ws = workset_name.into();
        self.mutate_project(project_id, actor, "workset_created", now_s, |hub| {
            hub.create_workset(project_id, actor, ws.clone())?;
            Ok(((), ws))
        })
    }

    pub fn borrow_workset(
        &self,
        project_id: &str,
        actor: &str,
        workset: &str,
        now_s: u64,
        lease_ttl_s: u64,
    ) -> Result<WorksetLease, WorkshareError> {
        self.mutate_project(project_id, actor, "workset_borrowed", now_s, |hub| {
            let lease = hub.borrow_workset(project_id, actor, workset, now_s, lease_ttl_s)?;
            Ok((lease, format!("{workset}:ttl={lease_ttl_s}")))
        })
    }

    pub fn release_workset(&self, project_id: &str, actor: &str, workset: &str, force: bool, now_s: u64) -> Result<(), WorkshareError> {
        self.mutate_project(project_id, actor, "workset_released", now_s, |hub| {
            hub.release_workset(project_id, actor, workset, force)?;
            Ok(((), format!("{workset}:force={force}")))
        })
    }

    pub fn sync_delta(&self, input: SyncDeltaInput<'_>) -> Result<SyncOutcome, WorkshareError> {
        let SyncDeltaInput { project_id, actor, base_revision, ops, resolutions, message, now_s } = input;
        self.mutate_project(project_id, actor, "delta_synced", now_s, |hub| {
            let outcome = hub.sync_delta(project_id, actor, base_revision, message, ops, resolutions, now_s)?;
            let detail = format!("rev={} applied={}", outcome.new_revision, outcome.applied_ops);
            Ok((outcome, detail))
        })
    }

    pub fn publish_snapshot(
        &self,
        project_id: &str,
        actor: &str,
        tag: impl Into<String>,
        notes: impl Into<String>,
        now_s: u64,
    ) -> Result<PublishSnapshot, WorkshareError> {
        let tag = tag.into();
        let notes = notes.into();
        self.mutate_project(project_id, actor, "snapshot_published", now_s, |hub| {
            let snap = hub.publish_snapshot(project_id, actor, tag.clone(), notes, now_s)?;
            Ok((snap, format!("tag={tag}")))
        })
    }

    pub fn load_project(&self, project_id: &str) -> Result<HostedProject, WorkshareError> {
        let conn = self.connect()?;
        let json: Option<String> = conn
            .query_row("SELECT payload_json FROM projects WHERE project_id = ?1", params![project_id], |r| r.get(0))
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select project failed: {e}")))?;
        let json = json.ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        serde_json::from_str(&json).map_err(|e| WorkshareError::Persistence(e.to_string()))
    }

    pub fn read_live_model(
        &self,
        project_id: &str,
        actor: &str,
    ) -> Result<(u64, std::collections::BTreeMap<String, ElementRecord>), WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        let (rev, elements) = hub.read_live_model(project_id, actor)?;
        Ok((rev, elements.clone()))
    }

    pub fn read_snapshot(&self, project_id: &str, actor: &str, tag: &str) -> Result<PublishSnapshot, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        Ok(hub.read_snapshot(project_id, actor, tag)?.clone())
    }

    pub fn record_snapshot_blob(
        &self,
        project_id: &str,
        tag: &str,
        blob_sha256: &str,
        size_bytes: usize,
        now_s: u64,
    ) -> Result<(), WorkshareError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        tx.execute(
            "INSERT OR IGNORE INTO snapshot_blobs (project_id, tag, blob_sha256, size_bytes, created_at_s)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, tag, blob_sha256, size_bytes as i64, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert snapshot_blob failed: {e}")))?;
        let existing: String = tx
            .query_row("SELECT blob_sha256 FROM snapshot_blobs WHERE project_id = ?1 AND tag = ?2", params![project_id, tag], |r| r.get(0))
            .map_err(|e| WorkshareError::Persistence(format!("verify snapshot_blob failed: {e}")))?;
        if existing != blob_sha256 {
            return Err(WorkshareError::Persistence(format!(
                "snapshot blob immutability conflict for {project_id}/{tag}: existing {existing}, attempted {blob_sha256}"
            )));
        }
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit snapshot_blob failed: {e}")))?;
        Ok(())
    }

    pub fn get_snapshot_blob_sha256(&self, project_id: &str, tag: &str) -> Result<Option<String>, WorkshareError> {
        let conn = self.connect()?;
        conn.query_row("SELECT blob_sha256 FROM snapshot_blobs WHERE project_id = ?1 AND tag = ?2", params![project_id, tag], |r| r.get(0))
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select snapshot_blob failed: {e}")))
    }

    pub fn diff_snapshots(&self, project_id: &str, actor: &str, from_tag: &str, to_tag: &str) -> Result<SnapshotDiff, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.diff_snapshots(project_id, actor, from_tag, to_tag)
    }

    pub fn list_audit_events(&self, project_id: &str, actor: &str, limit: usize) -> Result<Vec<AuditEvent>, WorkshareError> {
        // Enforce project membership & read permission before returning audit trail.
        let _ = self.read_live_model(project_id, actor)?;
        let conn = self.connect()?;
        let cap = limit.clamp(1, 500) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT seq, project_id, actor, event_type, detail, created_at_s
                 FROM audit_events
                 WHERE project_id = ?1
                 ORDER BY seq ASC
                 LIMIT ?2",
            )
            .map_err(|e| WorkshareError::Persistence(format!("prepare audit query failed: {e}")))?;
        let rows = stmt
            .query_map(params![project_id, cap], |r| {
                Ok(AuditEvent {
                    seq: r.get(0)?,
                    project_id: r.get(1)?,
                    actor: r.get(2)?,
                    event_type: r.get(3)?,
                    detail: r.get(4)?,
                    created_at_s: r.get::<_, i64>(5)? as u64,
                })
            })
            .map_err(|e| WorkshareError::Persistence(format!("query audit failed: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| WorkshareError::Persistence(format!("read audit row failed: {e}")))?);
        }
        Ok(out)
    }

    // ---- Phase 4: Borrowing Requests, Delta Packets, Clash/Issues, Rollback & Design Packages ----

    pub fn request_workset_borrow(
        &self,
        project_id: &str,
        actor: &str,
        workset: &str,
        requested_lease_ttl_s: u64,
        message: String,
        now_s: u64,
    ) -> Result<BorrowRequest, WorkshareError> {
        self.mutate_project(project_id, actor, "borrow_request_created", now_s, |hub| {
            let req = hub.request_workset_borrow(project_id, actor, workset, requested_lease_ttl_s, message, now_s)?;
            let detail = format!("id={} workset={}", req.id, req.workset);
            Ok((req, detail))
        })
    }

    pub fn resolve_borrow_request(
        &self,
        project_id: &str,
        actor: &str,
        request_id: &str,
        grant: bool,
        note: Option<String>,
        now_s: u64,
    ) -> Result<(BorrowRequest, Option<WorksetLease>), WorkshareError> {
        self.mutate_project(project_id, actor, "borrow_request_resolved", now_s, |hub| {
            let (req, lease) = hub.resolve_borrow_request(project_id, actor, request_id, grant, note, now_s)?;
            let detail = format!("id={} status={:?}", req.id, req.status);
            Ok(((req, lease), detail))
        })
    }

    pub fn list_borrow_requests(&self, project_id: &str, actor: &str, pending_only: bool) -> Result<Vec<BorrowRequest>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_borrow_requests(project_id, actor, pending_only)
    }

    pub fn relinquish_all_mine(&self, project_id: &str, actor: &str, now_s: u64) -> Result<Vec<String>, WorkshareError> {
        self.mutate_project(project_id, actor, "worksets_relinquished", now_s, |hub| {
            let names = hub.relinquish_all_mine(project_id, actor)?;
            let detail = format!("count={}", names.len());
            Ok((names, detail))
        })
    }

    pub fn pull_delta_since(&self, project_id: &str, actor: &str, since_revision: u64) -> Result<DeltaSyncPacket, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.pull_delta_since(project_id, actor, since_revision)
    }

    pub fn list_revisions(
        &self,
        project_id: &str,
        actor: &str,
        since_revision: Option<u64>,
        limit: usize,
    ) -> Result<Vec<RevisionEntry>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_revisions(project_id, actor, since_revision, limit)
    }

    pub fn restore_revision(
        &self,
        project_id: &str,
        actor: &str,
        target_revision: u64,
        reason: String,
        now_s: u64,
    ) -> Result<SyncOutcome, WorkshareError> {
        self.mutate_project(project_id, actor, "revision_restored", now_s, |hub| {
            let outcome = hub.restore_revision(project_id, actor, target_revision, reason, now_s)?;
            let detail = format!("target={target_revision} new_rev={}", outcome.new_revision);
            Ok((outcome, detail))
        })
    }

    pub fn create_issue(
        &self,
        project_id: &str,
        actor: &str,
        input: CreateIssueInput,
        now_s: u64,
    ) -> Result<CoordinationIssue, WorkshareError> {
        self.mutate_project(project_id, actor, "issue_created", now_s, |hub| {
            let issue = hub.create_issue(project_id, actor, input, now_s)?;
            let detail = format!("id={} kind={:?}", issue.id, issue.kind);
            Ok((issue, detail))
        })
    }

    pub fn add_issue_comment(
        &self,
        project_id: &str,
        actor: &str,
        issue_id: &str,
        body: String,
        now_s: u64,
    ) -> Result<IssueComment, WorkshareError> {
        self.mutate_project(project_id, actor, "issue_commented", now_s, |hub| {
            let cmt = hub.add_issue_comment(project_id, actor, issue_id, body, now_s)?;
            let detail = format!("issue={issue_id} comment={}", cmt.id);
            Ok((cmt, detail))
        })
    }

    pub fn transition_issue(
        &self,
        project_id: &str,
        actor: &str,
        issue_id: &str,
        input: TransitionIssueInput,
        now_s: u64,
    ) -> Result<CoordinationIssue, WorkshareError> {
        self.mutate_project(project_id, actor, "issue_transitioned", now_s, |hub| {
            let issue = hub.transition_issue(project_id, actor, issue_id, input, now_s)?;
            let detail = format!("id={} status={:?}", issue.id, issue.status);
            Ok((issue, detail))
        })
    }

    pub fn list_issues(
        &self,
        project_id: &str,
        actor: &str,
        status: Option<IssueStatus>,
    ) -> Result<Vec<CoordinationIssue>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_issues(project_id, actor, status)
    }

    pub fn run_clash_check(
        &self,
        project_id: &str,
        actor: &str,
        input: ClashCheckInput,
        now_s: u64,
    ) -> Result<Vec<ClashFinding>, WorkshareError> {
        // Always perform a read-only detection pass first outside BEGIN IMMEDIATE so models with
        // zero clashes never acquire a SQLite write lock.
        let read_only = ClashCheckInput { auto_create_issues: false, ..input.clone() };
        let project = self.load_project(project_id)?;
        let mut preview_hub = CentralHub::new_in_memory();
        preview_hub.import_project(project);
        let preview = preview_hub.run_clash_check(project_id, actor, &read_only, now_s)?;
        if !input.auto_create_issues || preview.is_empty() {
            return Ok(preview);
        }
        self.mutate_project(project_id, actor, "clash_check_completed", now_s, |hub| {
            let findings = hub.run_clash_check(project_id, actor, &input, now_s)?;
            let detail = format!("clashes={}", findings.len());
            Ok((findings, detail))
        })
    }

    pub fn share_design_package(
        &self,
        project_id: &str,
        actor: &str,
        input: SharePackageInput,
        now_s: u64,
    ) -> Result<DesignPackage, WorkshareError> {
        self.mutate_project(project_id, actor, "package_shared", now_s, |hub| {
            let pkg = hub.share_design_package(project_id, actor, input, now_s)?;
            let detail = format!("id={} tag={}", pkg.id, pkg.snapshot_tag);
            Ok((pkg, detail))
        })
    }

    pub fn consume_design_package(
        &self,
        project_id: &str,
        actor: &str,
        package_id: &str,
        note: String,
        now_s: u64,
    ) -> Result<DesignPackage, WorkshareError> {
        self.mutate_project(project_id, actor, "package_consumed", now_s, |hub| {
            let pkg = hub.consume_design_package(project_id, actor, package_id, note, now_s)?;
            let detail = format!("id={}", pkg.id);
            Ok((pkg, detail))
        })
    }

    pub fn list_design_packages(&self, project_id: &str, actor: &str) -> Result<Vec<DesignPackage>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_design_packages(project_id, actor)
    }

    // ========================================================================
    // Phase 5: Artifacts, Cross-Project Linked Models, Audit Chain & Webhooks
    // ========================================================================

    fn load_project_in_tx(tx: &rusqlite::Transaction<'_>, project_id: &str) -> Result<(HostedProject, i64), WorkshareError> {
        let row: Option<(i64, String)> = tx
            .query_row("SELECT version, payload_json FROM projects WHERE project_id = ?1", params![project_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select project failed: {e}")))?;
        let (version, json) = row.ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let project: HostedProject = serde_json::from_str(&json).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        Ok((project, version))
    }

    pub fn validate_attach_artifact_preconditions(
        &self,
        project_id: &str,
        actor: &str,
        input: &AttachArtifactInput,
    ) -> Result<(), WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.validate_attach_artifact_preconditions(project_id, actor, input)
    }

    pub fn attach_artifact(
        &self,
        project_id: &str,
        actor: &str,
        input: AttachArtifactInput,
        blob_sha256: String,
        size_bytes: usize,
        now_s: u64,
    ) -> Result<ModelArtifact, WorkshareError> {
        self.mutate_project(project_id, actor, "artifact_attached", now_s, |hub| {
            let art = hub.attach_artifact(project_id, actor, input, blob_sha256, size_bytes, now_s)?;
            let detail = format!("id={} kind={}", art.id, art.kind.extension());
            Ok((art, detail))
        })
    }

    pub fn list_artifacts(&self, project_id: &str, actor: &str, snapshot_tag: Option<&str>) -> Result<Vec<ModelArtifact>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_artifacts(project_id, actor, snapshot_tag)
    }

    pub fn get_artifact(&self, project_id: &str, actor: &str, artifact_id: &str) -> Result<ModelArtifact, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.get_artifact(project_id, actor, artifact_id)
    }

    pub fn link_model(&self, project_id: &str, actor: &str, input: LinkModelInput, now_s: u64) -> Result<LinkedModelRef, WorkshareError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let (host, version) = Self::load_project_in_tx(&tx, project_id)?;
        // Enforce host RBAC before touching source_project_id (prevents existence leaks).
        host.require_role(actor, Role::can_edit, "link external model")?;
        if input.source_project_id == project_id {
            return Err(WorkshareError::InvalidInput("cannot link a project to itself".to_string()));
        }
        let (source_proj, _) = Self::load_project_in_tx(&tx, &input.source_project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(host);
        hub.import_project(source_proj);
        let link = hub.link_model(project_id, actor, input, now_s)?;
        let detail = format!("id={} source={} tag={}", link.id, link.source_project_id, link.source_snapshot_tag);
        let updated = hub.export_project(project_id)?;
        let updated_json = serde_json::to_string(updated).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        let affected = tx
            .execute(
                "UPDATE projects SET version = ?1, payload_json = ?2, updated_at_s = ?3 WHERE project_id = ?4 AND version = ?5",
                params![version + 1, &updated_json, now_s as i64, project_id, version],
            )
            .map_err(|e| WorkshareError::Persistence(format!("update project failed: {e}")))?;
        if affected != 1 {
            return Err(WorkshareError::Persistence("optimistic version conflict".to_string()));
        }
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, actor, "model_linked", &detail, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(link)
    }

    pub fn sync_linked_model(
        &self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        new_snapshot_tag: &str,
        now_s: u64,
    ) -> Result<LinkedModelRef, WorkshareError> {
        self.sync_linked_model_scoped(project_id, actor, link_id, new_snapshot_tag, now_s, |_| Ok(()))
    }

    pub fn sync_linked_model_scoped<F>(
        &self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        new_snapshot_tag: &str,
        now_s: u64,
        check_source_scope: F,
    ) -> Result<LinkedModelRef, WorkshareError>
    where
        F: FnOnce(&str) -> Result<(), WorkshareError>,
    {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let (host, version) = Self::load_project_in_tx(&tx, project_id)?;
        // Enforce host RBAC before checking link_id or loading source project.
        host.require_role(actor, Role::can_edit, "sync linked model")?;
        let source_id = host
            .linked_models
            .get(link_id)
            .ok_or_else(|| WorkshareError::NotFound(format!("linked model `{link_id}` not found")))?
            .source_project_id
            .clone();
        check_source_scope(&source_id)?;
        let (source_proj, _) = Self::load_project_in_tx(&tx, &source_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(host);
        hub.import_project(source_proj);
        let link = hub.sync_linked_model(project_id, actor, link_id, new_snapshot_tag, now_s)?;
        let detail = format!("id={} tag={}", link.id, link.source_snapshot_tag);
        let updated = hub.export_project(project_id)?;
        let updated_json = serde_json::to_string(updated).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        let affected = tx
            .execute(
                "UPDATE projects SET version = ?1, payload_json = ?2, updated_at_s = ?3 WHERE project_id = ?4 AND version = ?5",
                params![version + 1, &updated_json, now_s as i64, project_id, version],
            )
            .map_err(|e| WorkshareError::Persistence(format!("update project failed: {e}")))?;
        if affected != 1 {
            return Err(WorkshareError::Persistence("optimistic version conflict".to_string()));
        }
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, actor, "model_link_synced", &detail, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(link)
    }

    pub fn unlink_model(&self, project_id: &str, actor: &str, link_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        self.mutate_project(project_id, actor, "model_unlinked", now_s, |hub| {
            hub.unlink_model(project_id, actor, link_id, now_s)?;
            Ok(((), format!("id={link_id}")))
        })
    }

    pub fn list_linked_models(&self, project_id: &str, actor: &str) -> Result<Vec<LinkedModelRef>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_linked_models(project_id, actor)
    }

    pub fn run_federated_clash_check(
        &self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        host_workset: Option<&str>,
        tolerance_m: f64,
    ) -> Result<Vec<ClashFinding>, WorkshareError> {
        self.run_federated_clash_check_scoped(project_id, actor, link_id, host_workset, tolerance_m, |_| Ok(()))
    }

    pub fn run_federated_clash_check_scoped<F>(
        &self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        host_workset: Option<&str>,
        tolerance_m: f64,
        check_source_scope: F,
    ) -> Result<Vec<ClashFinding>, WorkshareError>
    where
        F: FnOnce(&str) -> Result<(), WorkshareError>,
    {
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(|e| WorkshareError::Persistence(format!("begin read tx failed: {e}")))?;
        let (host, _) = Self::load_project_in_tx(&tx, project_id)?;
        // Enforce host RBAC before checking link_id or loading source project.
        host.require_role(actor, Role::can_read_live, "run federated clash check")?;
        let source_id = host
            .linked_models
            .get(link_id)
            .ok_or_else(|| WorkshareError::NotFound(format!("linked model `{link_id}` not found")))?
            .source_project_id
            .clone();
        check_source_scope(&source_id)?;
        let (source, _) = Self::load_project_in_tx(&tx, &source_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(host);
        hub.import_project(source);
        hub.run_federated_clash_check(project_id, actor, link_id, host_workset, tolerance_m)
    }

    pub fn verify_audit_chain(&self, project_id: &str, actor: &str) -> Result<AuditChainReport, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.verify_audit_chain(project_id, actor)
    }

    pub fn list_audit_chain(&self, project_id: &str, actor: &str, limit: usize) -> Result<Vec<AuditChainEntry>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_audit_chain(project_id, actor, limit)
    }

    pub fn create_webhook(
        &self,
        project_id: &str,
        actor: &str,
        input: CreateWebhookInput,
        now_s: u64,
    ) -> Result<WebhookSubscription, WorkshareError> {
        self.mutate_project(project_id, actor, "webhook_created", now_s, |hub| {
            let sub = hub.create_webhook(project_id, actor, input, now_s)?;
            let detail = format!("id={}", sub.id);
            Ok((sub, detail))
        })
    }

    pub fn list_webhooks(&self, project_id: &str, actor: &str) -> Result<Vec<WebhookSubscription>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_webhooks(project_id, actor)
    }

    pub fn delete_webhook(&self, project_id: &str, actor: &str, webhook_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        self.mutate_project(project_id, actor, "webhook_deleted", now_s, |hub| {
            hub.delete_webhook(project_id, actor, webhook_id, now_s)?;
            Ok(((), format!("id={webhook_id}")))
        })
    }
}
