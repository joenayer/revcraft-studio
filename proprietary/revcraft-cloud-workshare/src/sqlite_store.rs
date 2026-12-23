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

use crate::bcf_zip::BcfImportReport;
use crate::phase4::{
    BorrowRequest, ClashCheckInput, ClashFinding, CoordinationIssue, CreateIssueInput, DeltaSyncPacket, DesignPackage, IssueComment,
    IssueStatus, SharePackageInput, TransitionIssueInput,
};
use crate::phase5::{
    AttachArtifactInput, AuditChainEntry, AuditChainReport, CreateWebhookInput, LinkModelInput, LinkedModelRef, ModelArtifact,
    WebhookSubscription,
};
use crate::phase6::{CdeState, CreateSubmittalInput, ReviewSubmittalInput, SubmittalRecord};
use crate::phase9::{
    ClashExclusionRule, ClashMatrixReport, ClashTriageRecord, CreateClashExclusionRuleInput, CreateTransmittalInput,
    HeartbeatPresenceInput, PresenceEntry, ServerMetricsSnapshot, SetClashTriageInput, TransmittalPackage,
};
use crate::webhook_worker::{
    DEFAULT_WEBHOOK_MAX_ATTEMPTS, DispatchBatchSummary, WebhookDeliveryRecord, WebhookDeliveryStatus, dispatch_signed_webhook_http,
    webhook_backoff_secs,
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
            );
            CREATE TABLE IF NOT EXISTS webhook_secrets (
                project_id TEXT NOT NULL REFERENCES projects(project_id),
                webhook_id TEXT NOT NULL,
                signing_secret TEXT NOT NULL,
                allow_loopback_http INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (project_id, webhook_id)
            );
            CREATE TABLE IF NOT EXISTS webhook_deliveries (
                delivery_id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id TEXT NOT NULL REFERENCES projects(project_id),
                webhook_id TEXT NOT NULL,
                url TEXT NOT NULL,
                event_type TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                status TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                max_attempts INTEGER NOT NULL DEFAULT 5,
                next_attempt_at_s INTEGER NOT NULL,
                last_http_status INTEGER,
                last_error TEXT,
                claim_token TEXT,
                locked_until_s INTEGER NOT NULL DEFAULT 0,
                created_at_s INTEGER NOT NULL,
                updated_at_s INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_due ON webhook_deliveries(status, next_attempt_at_s);
            CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_project ON webhook_deliveries(project_id, delivery_id DESC);
            CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_hook ON webhook_deliveries(project_id, webhook_id, status);",
        )
        .map_err(|e| WorkshareError::Persistence(format!("sqlite schema init failed: {e}")))?;
        let _ = conn.execute("ALTER TABLE webhook_deliveries ADD COLUMN claim_token TEXT", []);
        let _ = conn.execute("ALTER TABLE webhook_deliveries ADD COLUMN locked_until_s INTEGER NOT NULL DEFAULT 0", []);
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
        let signing_secret = input.secret.clone();
        let allow_loopback = i64::from(input.allow_loopback_http);
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let (project, version) = Self::load_project_in_tx(&tx, project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        let sub = hub.create_webhook(project_id, actor, input, now_s)?;
        let detail = format!("id={}", sub.id);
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
            "INSERT INTO webhook_secrets(project_id, webhook_id, signing_secret, allow_loopback_http) VALUES (?1, ?2, ?3, ?4)",
            params![project_id, &sub.id, &signing_secret, allow_loopback],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert webhook_secrets failed: {e}")))?;
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, actor, "webhook_created", &detail, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(sub)
    }

    pub fn list_webhooks(&self, project_id: &str, actor: &str) -> Result<Vec<WebhookSubscription>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_webhooks(project_id, actor)
    }

    pub fn delete_webhook(&self, project_id: &str, actor: &str, webhook_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let (project, version) = Self::load_project_in_tx(&tx, project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.delete_webhook(project_id, actor, webhook_id, now_s)?;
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
        tx.execute("DELETE FROM webhook_secrets WHERE project_id = ?1 AND webhook_id = ?2", params![project_id, webhook_id])
            .map_err(|e| WorkshareError::Persistence(format!("delete webhook_secrets failed: {e}")))?;
        tx.execute(
            "UPDATE webhook_deliveries SET status = 'dead_letter', last_error = 'webhook deleted', claim_token = NULL, locked_until_s = 0, updated_at_s = ?1 \
             WHERE project_id = ?2 AND webhook_id = ?3 AND status IN ('pending', 'in_flight')",
            params![now_s as i64, project_id, webhook_id],
        )
        .map_err(|e| WorkshareError::Persistence(format!("cancel webhook_deliveries failed: {e}")))?;
        let detail = format!("id={webhook_id}");
        tx.execute(
            "INSERT INTO audit_events(project_id, actor, event_type, detail, created_at_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, actor, "webhook_deleted", &detail, now_s as i64],
        )
        .map_err(|e| WorkshareError::Persistence(format!("insert audit failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(())
    }

    // ========================================================================
    // Phase 6: ISO 19650 Submittals, Native BCF .bcfzip, & Outbound Webhooks
    // ========================================================================

    pub fn create_submittal(
        &self,
        project_id: &str,
        actor: &str,
        input: CreateSubmittalInput,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "submittal_created", now_s, |hub| {
            let sub = hub.create_submittal(project_id, actor, input, now_s)?;
            let detail = format!("id={} code={}", sub.id, sub.suitability_code);
            Ok((sub, detail))
        })
    }

    pub fn submit_submittal_for_review(
        &self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "submittal_shared", now_s, |hub| {
            let sub = hub.submit_submittal_for_review(project_id, actor, submittal_id, now_s)?;
            let detail = format!("id={} state=shared", sub.id);
            Ok((sub, detail))
        })
    }

    pub fn review_submittal(
        &self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        input: ReviewSubmittalInput,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "submittal_reviewed", now_s, |hub| {
            let sub = hub.review_submittal(project_id, actor, submittal_id, input, now_s)?;
            let detail = format!("id={} state={:?}", sub.id, sub.cde_state);
            Ok((sub, detail))
        })
    }

    pub fn publish_submittal(
        &self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "submittal_published", now_s, |hub| {
            let sub = hub.publish_submittal(project_id, actor, submittal_id, now_s)?;
            let detail = format!("id={} state=published", sub.id);
            Ok((sub, detail))
        })
    }

    pub fn archive_submittal(
        &self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "submittal_archived", now_s, |hub| {
            let sub = hub.archive_submittal(project_id, actor, submittal_id, now_s)?;
            let detail = format!("id={} state=archived", sub.id);
            Ok((sub, detail))
        })
    }

    pub fn list_submittals(
        &self,
        project_id: &str,
        actor: &str,
        state_filter: Option<CdeState>,
    ) -> Result<Vec<SubmittalRecord>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_submittals(project_id, actor, state_filter)
    }

    pub fn export_bcfzip(&self, project_id: &str, actor: &str) -> Result<Vec<u8>, WorkshareError> {
        self.export_bcfzip_with_version(project_id, actor, crate::bcf_zip::BcfVersion::V2_1)
    }

    pub fn export_bcfzip_with_version(
        &self,
        project_id: &str,
        actor: &str,
        version: crate::bcf_zip::BcfVersion,
    ) -> Result<Vec<u8>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.export_bcfzip_with_version(project_id, actor, None, version)
    }

    pub fn import_bcfzip(&self, project_id: &str, actor: &str, bytes: &[u8], now_s: u64) -> Result<BcfImportReport, WorkshareError> {
        self.mutate_project(project_id, actor, "bcf_imported", now_s, |hub| {
            let report = hub.import_bcfzip(project_id, actor, bytes, now_s)?;
            let detail = format!("imported={} skipped={}", report.imported_count, report.skipped_duplicate_count);
            Ok((report, detail))
        })
    }

    /// Enqueues durable outbound webhook deliveries for all active subscriptions on `project_id`
    /// that match `event_type`.
    pub fn enqueue_webhook_event(
        &self,
        project_id: &str,
        event_type: &str,
        payload: &serde_json::Value,
        now_s: u64,
    ) -> Result<usize, WorkshareError> {
        let payload_json = serde_json::to_string(payload).map_err(|e| WorkshareError::Persistence(e.to_string()))?;
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let Some((project, _)) = Self::load_project_in_tx(&tx, project_id).ok() else {
            return Ok(0);
        };
        let mut count = 0usize;
        for sub in project.webhooks.values() {
            if !sub.enabled || !sub.events.iter().any(|e| e == event_type) {
                continue;
            }
            tx.execute(
                "INSERT INTO webhook_deliveries(\
                    project_id, webhook_id, url, event_type, payload_json, status, attempts, max_attempts, \
                    next_attempt_at_s, last_http_status, last_error, created_at_s, updated_at_s\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?7, NULL, NULL, ?8, ?9)",
                params![
                    project_id,
                    &sub.id,
                    &sub.url,
                    event_type,
                    &payload_json,
                    i64::from(DEFAULT_WEBHOOK_MAX_ATTEMPTS),
                    now_s as i64,
                    now_s as i64,
                    now_s as i64,
                ],
            )
            .map_err(|e| WorkshareError::Persistence(format!("insert webhook_deliveries failed: {e}")))?;
            count += 1;
        }
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(count)
    }

    fn row_to_webhook_delivery(r: &rusqlite::Row<'_>) -> rusqlite::Result<WebhookDeliveryRecord> {
        let id: i64 = r.get(0)?;
        let status_str: String = r.get(6)?;
        let status = WebhookDeliveryStatus::parse(&status_str).unwrap_or(WebhookDeliveryStatus::DeadLetter);
        let last_http_status: Option<i64> = r.get(10)?;
        Ok(WebhookDeliveryRecord {
            delivery_id: id.to_string(),
            project_id: r.get(1)?,
            webhook_id: r.get(2)?,
            target_url: r.get(3)?,
            event_type: r.get(4)?,
            payload_json: r.get(5)?,
            status,
            attempts: r.get::<_, i64>(7)?.max(0) as u32,
            max_attempts: r.get::<_, i64>(8)?.max(1) as u32,
            next_attempt_at_s: r.get::<_, i64>(9)?.max(0) as u64,
            last_http_status: last_http_status.and_then(|v| u16::try_from(v).ok()),
            last_error: r.get(11)?,
            created_at_s: r.get::<_, i64>(12)?.max(0) as u64,
            updated_at_s: r.get::<_, i64>(13)?.max(0) as u64,
        })
    }

    pub fn list_webhook_deliveries(
        &self,
        project_id: &str,
        actor: &str,
        limit: usize,
    ) -> Result<Vec<WebhookDeliveryRecord>, WorkshareError> {
        let project = self.load_project(project_id)?;
        project.require_role(actor, Role::can_admin, "list webhook deliveries")?;
        let capped = limit.clamp(1, 200) as i64;
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT delivery_id, project_id, webhook_id, url, event_type, payload_json, status, attempts, max_attempts, \
                        next_attempt_at_s, last_http_status, last_error, created_at_s, updated_at_s \
                 FROM webhook_deliveries WHERE project_id = ?1 ORDER BY delivery_id DESC LIMIT ?2",
            )
            .map_err(|e| WorkshareError::Persistence(format!("prepare list_webhook_deliveries failed: {e}")))?;
        let rows = stmt
            .query_map(params![project_id, capped], Self::row_to_webhook_delivery)
            .map_err(|e| WorkshareError::Persistence(format!("query list_webhook_deliveries failed: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| WorkshareError::Persistence(format!("row decode failed: {e}")))?);
        }
        Ok(out)
    }

    pub fn replay_dead_letter(
        &self,
        project_id: &str,
        actor: &str,
        delivery_id: i64,
        now_s: u64,
    ) -> Result<WebhookDeliveryRecord, WorkshareError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
        let (project, _) = Self::load_project_in_tx(&tx, project_id)?;
        project.require_role(actor, Role::can_admin, "replay dead-letter webhook delivery")?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT webhook_id, status FROM webhook_deliveries WHERE delivery_id = ?1 AND project_id = ?2",
                params![delivery_id, project_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select webhook_delivery failed: {e}")))?;
        let (webhook_id, status) = row.ok_or_else(|| WorkshareError::NotFound(format!("webhook delivery `{delivery_id}` not found")))?;
        if status != "dead_letter" {
            return Err(WorkshareError::Conflict(format!("webhook delivery `{delivery_id}` is `{status}`, not `dead_letter`")));
        }
        let secret_exists: Option<i64> = tx
            .query_row("SELECT 1 FROM webhook_secrets WHERE project_id = ?1 AND webhook_id = ?2", params![project_id, &webhook_id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| WorkshareError::Persistence(format!("select webhook_secrets failed: {e}")))?;
        if secret_exists.is_none() || !project.webhooks.get(&webhook_id).is_some_and(|w| w.enabled) {
            return Err(WorkshareError::Conflict(format!("webhook subscription `{webhook_id}` is disabled or no longer exists")));
        }
        tx.execute(
            "UPDATE webhook_deliveries SET status = 'pending', attempts = 0, next_attempt_at_s = ?1, \
                    last_http_status = NULL, last_error = NULL, claim_token = NULL, locked_until_s = 0, updated_at_s = ?2 \
             WHERE delivery_id = ?3 AND project_id = ?4",
            params![now_s as i64, now_s as i64, delivery_id, project_id],
        )
        .map_err(|e| WorkshareError::Persistence(format!("replay update failed: {e}")))?;
        let updated = tx
            .query_row(
                "SELECT delivery_id, project_id, webhook_id, url, event_type, payload_json, status, attempts, max_attempts, \
                        next_attempt_at_s, last_http_status, last_error, created_at_s, updated_at_s \
                 FROM webhook_deliveries WHERE delivery_id = ?1 AND project_id = ?2",
                params![delivery_id, project_id],
                Self::row_to_webhook_delivery,
            )
            .map_err(|e| WorkshareError::Persistence(format!("select replayed delivery failed: {e}")))?;
        tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        Ok(updated)
    }

    /// Dispatches due outbound webhook deliveries (`pending` with `next_attempt_at_s <= now_s`,
    /// or expired `in_flight` leases with `locked_until_s <= now_s`), atomically claiming rows
    /// inside `BEGIN IMMEDIATE` before releasing the SQLite lock for DNS-pinned HTTP/1.1 I/O.
    pub async fn dispatch_due_webhooks(
        &self,
        project_id: Option<&str>,
        now_s: u64,
        limit: usize,
    ) -> Result<DispatchBatchSummary, WorkshareError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CLAIM_SEQ: AtomicU64 = AtomicU64::new(1);

        struct PendingJob {
            row_id: i64,
            record: WebhookDeliveryRecord,
            secret: Option<(String, bool)>,
            claim_token: String,
        }
        struct RawPendingRow {
            row_id: i64,
            record: WebhookDeliveryRecord,
            secret: Option<(String, bool)>,
        }

        let capped = limit.clamp(1, 50) as i64;
        let lease_until = now_s.saturating_add(crate::webhook_worker::WEBHOOK_CLAIM_LEASE_SECS) as i64;
        let jobs: Vec<PendingJob> = {
            let mut conn = self.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
            let sql = if project_id.is_some() {
                "SELECT d.delivery_id, d.project_id, d.webhook_id, d.url, d.event_type, d.payload_json, d.status, \
                        d.attempts, d.max_attempts, d.next_attempt_at_s, d.last_http_status, d.last_error, \
                        d.created_at_s, d.updated_at_s, s.signing_secret, s.allow_loopback_http \
                 FROM webhook_deliveries d \
                 LEFT JOIN webhook_secrets s ON d.project_id = s.project_id AND d.webhook_id = s.webhook_id \
                 WHERE d.project_id = ?1 AND ((d.status = 'pending' AND d.next_attempt_at_s <= ?2) \
                                           OR (d.status = 'in_flight' AND d.locked_until_s <= ?2)) \
                 ORDER BY d.delivery_id ASC LIMIT ?3"
            } else {
                "SELECT d.delivery_id, d.project_id, d.webhook_id, d.url, d.event_type, d.payload_json, d.status, \
                        d.attempts, d.max_attempts, d.next_attempt_at_s, d.last_http_status, d.last_error, \
                        d.created_at_s, d.updated_at_s, s.signing_secret, s.allow_loopback_http \
                 FROM webhook_deliveries d \
                 LEFT JOIN webhook_secrets s ON d.project_id = s.project_id AND d.webhook_id = s.webhook_id \
                 WHERE (d.status = 'pending' AND d.next_attempt_at_s <= ?1) \
                    OR (d.status = 'in_flight' AND d.locked_until_s <= ?1) \
                 ORDER BY d.delivery_id ASC LIMIT ?2"
            };
            let mut out = Vec::new();
            {
                let mut stmt =
                    tx.prepare(sql).map_err(|e| WorkshareError::Persistence(format!("prepare dispatch_due_webhooks failed: {e}")))?;
                let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<RawPendingRow> {
                    let row_id: i64 = r.get(0)?;
                    let record = Self::row_to_webhook_delivery(r)?;
                    let sec: Option<String> = r.get(14)?;
                    let allow: Option<i64> = r.get(15)?;
                    Ok(RawPendingRow { row_id, record, secret: sec.map(|s| (s, allow.unwrap_or(0) != 0)) })
                };
                let rows = if let Some(pid) = project_id {
                    stmt.query_map(params![pid, now_s as i64, capped], mapper)
                } else {
                    stmt.query_map(params![now_s as i64, capped], mapper)
                }
                .map_err(|e| WorkshareError::Persistence(format!("query dispatch_due_webhooks failed: {e}")))?;
                for row in rows {
                    let RawPendingRow { row_id, record, secret } =
                        row.map_err(|e| WorkshareError::Persistence(format!("decode pending webhook job failed: {e}")))?;
                    let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
                    let claim_token = format!("claim-{now_s}-{seq}");
                    out.push(PendingJob { row_id, record, secret, claim_token });
                }
            }
            for job in &out {
                tx.execute(
                    "UPDATE webhook_deliveries SET status = 'in_flight', claim_token = ?1, locked_until_s = ?2, updated_at_s = ?3 \
                     WHERE delivery_id = ?4",
                    params![&job.claim_token, lease_until, now_s as i64, job.row_id],
                )
                .map_err(|e| WorkshareError::Persistence(format!("claim webhook_delivery failed: {e}")))?;
            }
            tx.commit().map_err(|e| WorkshareError::Persistence(format!("claim commit failed: {e}")))?;
            out
        };

        let mut summary = DispatchBatchSummary::default();
        for job in jobs {
            summary.attempted += 1;
            let next_attempts = job.record.attempts.saturating_add(1);
            let (new_status, next_at, http_status, err_msg): (&str, u64, Option<i64>, Option<String>) = match job.secret {
                None => {
                    summary.dead_lettered += 1;
                    ("dead_letter", now_s, None, Some("webhook signing secret missing".to_string()))
                }
                Some((secret, allow_loopback)) => match dispatch_signed_webhook_http(&job.record, &secret, allow_loopback, now_s).await {
                    Ok(status) if (200..300).contains(&status) => {
                        summary.delivered += 1;
                        ("delivered", now_s, Some(i64::from(status)), None)
                    }
                    Ok(status) => {
                        let msg = format!("non-2xx HTTP status {status}");
                        if next_attempts >= job.record.max_attempts {
                            summary.dead_lettered += 1;
                            ("dead_letter", now_s, Some(i64::from(status)), Some(msg))
                        } else {
                            summary.rescheduled += 1;
                            ("pending", now_s.saturating_add(webhook_backoff_secs(next_attempts)), Some(i64::from(status)), Some(msg))
                        }
                    }
                    Err(e) => {
                        if next_attempts >= job.record.max_attempts {
                            summary.dead_lettered += 1;
                            ("dead_letter", now_s, None, Some(e))
                        } else {
                            summary.rescheduled += 1;
                            ("pending", now_s.saturating_add(webhook_backoff_secs(next_attempts)), None, Some(e))
                        }
                    }
                },
            };
            let mut conn = self.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| WorkshareError::Persistence(format!("begin immediate failed: {e}")))?;
            tx.execute(
                "UPDATE webhook_deliveries SET status = ?1, attempts = ?2, next_attempt_at_s = ?3, \
                        last_http_status = ?4, last_error = ?5, claim_token = NULL, locked_until_s = 0, updated_at_s = ?6 \
                 WHERE delivery_id = ?7 AND status = 'in_flight' AND claim_token = ?8",
                params![
                    new_status,
                    i64::from(next_attempts),
                    next_at as i64,
                    http_status,
                    err_msg.as_deref(),
                    now_s as i64,
                    job.row_id,
                    &job.claim_token
                ],
            )
            .map_err(|e| WorkshareError::Persistence(format!("update webhook_delivery failed: {e}")))?;
            tx.commit().map_err(|e| WorkshareError::Persistence(format!("commit failed: {e}")))?;
        }
        Ok(summary)
    }

    // -------------------------------------------------------------------------
    // Phase 9: Clash Matrix & Rules, ISO 19650 Transmittals, Presence & Metrics
    // -------------------------------------------------------------------------

    pub fn add_clash_exclusion_rule(
        &self,
        project_id: &str,
        actor: &str,
        input: CreateClashExclusionRuleInput,
        now_s: u64,
    ) -> Result<ClashExclusionRule, WorkshareError> {
        self.mutate_project(project_id, actor, "clash_exclusion_rule_added", now_s, |hub| {
            let rule = hub.add_clash_exclusion_rule(project_id, actor, input, now_s)?;
            let detail = format!("id={}", rule.id);
            Ok((rule, detail))
        })
    }

    pub fn list_clash_exclusion_rules(&self, project_id: &str, actor: &str) -> Result<Vec<ClashExclusionRule>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_clash_exclusion_rules(project_id, actor)
    }

    pub fn delete_clash_exclusion_rule(&self, project_id: &str, actor: &str, rule_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        self.mutate_project(project_id, actor, "clash_exclusion_rule_deleted", now_s, |hub| {
            hub.delete_clash_exclusion_rule(project_id, actor, rule_id, now_s)?;
            Ok(((), format!("id={rule_id}")))
        })
    }

    pub fn set_clash_triage(
        &self,
        project_id: &str,
        actor: &str,
        input: SetClashTriageInput,
        now_s: u64,
    ) -> Result<ClashTriageRecord, WorkshareError> {
        self.mutate_project(project_id, actor, "clash_triage_updated", now_s, |hub| {
            let rec = hub.set_clash_triage(project_id, actor, input, now_s)?;
            let detail = format!("fp={} status={:?}", rec.fingerprint, rec.status);
            Ok((rec, detail))
        })
    }

    pub fn compute_clash_matrix(&self, project_id: &str, actor: &str, tolerance_m: f64) -> Result<ClashMatrixReport, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.compute_clash_matrix(project_id, actor, tolerance_m)
    }

    pub fn create_transmittal(
        &self,
        project_id: &str,
        actor: &str,
        input: CreateTransmittalInput,
        now_s: u64,
    ) -> Result<TransmittalPackage, WorkshareError> {
        self.mutate_project(project_id, actor, "transmittal_created", now_s, |hub| {
            let pkg = hub.create_transmittal(project_id, actor, input, now_s)?;
            let detail = format!("id={} purpose={}", pkg.id, pkg.purpose_code);
            Ok((pkg, detail))
        })
    }

    pub fn acknowledge_transmittal(
        &self,
        project_id: &str,
        actor: &str,
        transmittal_id: &str,
        note: &str,
        now_s: u64,
    ) -> Result<TransmittalPackage, WorkshareError> {
        self.mutate_project(project_id, actor, "transmittal_acknowledged", now_s, |hub| {
            let pkg = hub.acknowledge_transmittal(project_id, actor, transmittal_id, note, now_s)?;
            let detail = format!("id={transmittal_id}");
            Ok((pkg, detail))
        })
    }

    pub fn list_transmittals(&self, project_id: &str, actor: &str) -> Result<Vec<TransmittalPackage>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_transmittals(project_id, actor)
    }

    pub fn heartbeat_presence(
        &self,
        project_id: &str,
        actor: &str,
        input: HeartbeatPresenceInput,
        now_s: u64,
    ) -> Result<Vec<PresenceEntry>, WorkshareError> {
        self.mutate_project(project_id, actor, "presence_heartbeat", now_s, |hub| {
            let active = hub.heartbeat_presence(project_id, actor, input, now_s)?;
            let detail = format!("active_users={}", active.len());
            Ok((active, detail))
        })
    }

    pub fn list_presence(&self, project_id: &str, actor: &str, now_s: u64) -> Result<Vec<PresenceEntry>, WorkshareError> {
        let project = self.load_project(project_id)?;
        let mut hub = CentralHub::new_in_memory();
        hub.import_project(project);
        hub.list_presence(project_id, actor, now_s)
    }

    /// Aggregates non-PII server telemetry across all hosted projects and webhook queues
    /// for Prometheus `/v1/metrics` scraping inside a consistent read transaction using a
    /// lightweight serde projection (skipping heavy elements/history/snapshots). Requires
    /// the caller to hold `Role::Admin` on at least one hosted project.
    pub fn collect_metrics_snapshot_for_admin(
        &self,
        actor: &str,
        now_s: u64,
        oidc_providers_configured: usize,
        uptime_seconds: u64,
    ) -> Result<ServerMetricsSnapshot, WorkshareError> {
        #[derive(Deserialize)]
        struct MetricsWorksetProjection {
            #[serde(default)]
            lease: Option<WorksetLease>,
        }
        #[derive(Deserialize)]
        struct MetricsIssueProjection {
            status: IssueStatus,
        }
        #[derive(Deserialize)]
        struct MetricsPresenceProjection {
            expires_at_s: u64,
        }
        #[derive(Deserialize)]
        struct MetricsProjectProjection {
            #[serde(default)]
            members: std::collections::BTreeMap<String, Role>,
            #[serde(default)]
            worksets: std::collections::BTreeMap<String, MetricsWorksetProjection>,
            #[serde(default)]
            issues: std::collections::BTreeMap<String, MetricsIssueProjection>,
            #[serde(default)]
            transmittals: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
            #[serde(default)]
            presence: std::collections::BTreeMap<String, MetricsPresenceProjection>,
        }

        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| WorkshareError::Persistence(format!("begin metrics read tx failed: {e}")))?;
        let mut snap = ServerMetricsSnapshot { oidc_providers_configured, uptime_seconds, ..Default::default() };
        let mut is_admin = false;

        {
            let mut stmt = tx
                .prepare("SELECT payload_json FROM projects")
                .map_err(|e| WorkshareError::Persistence(format!("prepare metrics projects failed: {e}")))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| WorkshareError::Persistence(format!("query metrics projects failed: {e}")))?;
            for row in rows {
                let raw = row.map_err(|e| WorkshareError::Persistence(format!("read project payload_json failed: {e}")))?;
                let proj: MetricsProjectProjection =
                    serde_json::from_str(&raw).map_err(|e| WorkshareError::Persistence(format!("decode project failed: {e}")))?;
                if proj.members.get(actor).copied().is_some_and(Role::can_admin) {
                    is_admin = true;
                }
                snap.projects_total += 1;
                snap.active_leases_total +=
                    proj.worksets.values().filter(|w| w.lease.as_ref().is_some_and(|l| l.expires_at_s > now_s)).count();
                snap.open_issues_total +=
                    proj.issues.values().filter(|i| matches!(i.status, IssueStatus::Open | IssueStatus::InProgress)).count();
                snap.transmittals_total += proj.transmittals.len();
                snap.active_presence_total += proj.presence.values().filter(|p| p.expires_at_s > now_s).count();
            }
        }

        if !is_admin {
            return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "scrape server metrics" });
        }

        {
            let mut stmt = tx
                .prepare("SELECT status, COUNT(*) FROM webhook_deliveries GROUP BY status")
                .map_err(|e| WorkshareError::Persistence(format!("prepare metrics webhooks failed: {e}")))?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| WorkshareError::Persistence(format!("query metrics webhooks failed: {e}")))?;
            for row in rows {
                let (status, count) = row.map_err(|e| WorkshareError::Persistence(format!("read webhook metric failed: {e}")))?;
                let c = usize::try_from(count.max(0)).unwrap_or(0);
                match status.as_str() {
                    "pending" => snap.webhook_pending = c,
                    "in_flight" => snap.webhook_in_flight = c,
                    "delivered" => snap.webhook_delivered = c,
                    "dead_letter" => snap.webhook_dead_letter = c,
                    _ => {}
                }
            }
        }

        Ok(snap)
    }
}
