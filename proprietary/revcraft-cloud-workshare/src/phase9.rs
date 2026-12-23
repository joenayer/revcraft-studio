//! Phase 9: ACC Model Coordination Clash Matrix & Exclusion Rules, ISO 19650 Formal Transmittals,
//! Live Multi-User Presence Heartbeats & Prometheus Metrics Snapshot.

use std::collections::{BTreeMap, BTreeSet};

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use crate::phase4::{
    MAX_CLASH_ELEMENTS, MAX_CLASH_FINDINGS, MAX_CLASH_TOLERANCE_M, MAX_TEXT_FIELD_LEN, check_clean_single_line, check_clean_text,
    extract_aabb, next_id,
};
use crate::phase5::append_audit_chain;
use crate::phase6::CdeState;
use crate::{CentralHub, ElementRecord, Role, WorkshareError};

pub const MAX_CLASH_EXCLUSION_RULES: usize = 256;
pub const MAX_CLASH_TRIAGES: usize = 2_000;
pub const MAX_TRANSMITTAL_ITEMS: usize = 64;
pub const MAX_TRANSMITTAL_RECIPIENTS: usize = 64;
pub const MIN_PRESENCE_TTL_S: u64 = 10;
pub const MAX_PRESENCE_TTL_S: u64 = 600;

const ALLOWED_TRANSMITTAL_PURPOSES: &[&str] = &["S0", "S1", "S2", "S3", "S4", "A1", "B1", "CR"];

/// Persistent triage status for a canonical clash pair (`element_a::element_b`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClashTriageStatus {
    New,
    Active,
    Reviewed,
    NotAnIssue,
    Resolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClashTriageRecord {
    pub fingerprint: String,
    pub status: ClashTriageStatus,
    pub updated_by: String,
    pub updated_at_s: u64,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetClashTriageInput {
    pub fingerprint: String,
    pub status: ClashTriageStatus,
    #[serde(default)]
    pub note: String,
}

/// Configurable exclusion rule suppressing expected or non-actionable clash pairs
/// in the Model Coordination clash matrix (by workset pair and/or category pair).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClashExclusionRule {
    pub id: String,
    pub workset_a: Option<String>,
    pub workset_b: Option<String>,
    pub category_a: Option<String>,
    pub category_b: Option<String>,
    pub reason: String,
    pub created_by: String,
    pub created_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateClashExclusionRuleInput {
    #[serde(default)]
    pub workset_a: Option<String>,
    #[serde(default)]
    pub workset_b: Option<String>,
    #[serde(default)]
    pub category_a: Option<String>,
    #[serde(default)]
    pub category_b: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClashMatrixCell {
    pub workset_a: String,
    pub workset_b: String,
    pub total_clashes: usize,
    pub active_clashes: usize,
    pub resolved_or_ignored_clashes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClashMatrixItem {
    pub fingerprint: String,
    pub element_a: String,
    pub element_b: String,
    pub workset_a: String,
    pub workset_b: String,
    pub category_a: String,
    pub category_b: String,
    pub overlap_volume_m3: f64,
    pub centroid_m: [f64; 3],
    pub triage_status: ClashTriageStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClashMatrixReport {
    pub project_id: String,
    pub revision: u64,
    pub tolerance_m: f64,
    pub worksets: Vec<String>,
    pub cells: Vec<ClashMatrixCell>,
    pub items: Vec<ClashMatrixItem>,
    pub total_clashes: usize,
    pub excluded_pairs_count: usize,
    pub truncated: bool,
    pub triage_counts: BTreeMap<ClashTriageStatus, usize>,
}

/// Recipient acknowledgment for an ISO 19650 formal transmittal package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransmittalAck {
    pub recipient: String,
    pub acknowledged_at_s: u64,
    pub note: String,
}

/// Immutable ISO 19650 formal transmittal package bundling published snapshots,
/// published/archived submittals, and native model artifacts with SHA-256 manifest digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransmittalPackage {
    pub id: String,
    pub title: String,
    pub cover_note: String,
    pub purpose_code: String,
    pub issued_by: String,
    pub issued_at_s: u64,
    pub snapshot_tags: Vec<String>,
    pub submittal_ids: Vec<String>,
    pub artifact_ids: Vec<String>,
    pub recipients: Vec<String>,
    pub acknowledgments: BTreeMap<String, TransmittalAck>,
    pub manifest_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTransmittalInput {
    pub title: String,
    #[serde(default)]
    pub cover_note: String,
    pub purpose_code: String,
    #[serde(default)]
    pub snapshot_tags: Vec<String>,
    #[serde(default)]
    pub submittal_ids: Vec<String>,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
    pub recipients: Vec<String>,
}

/// Live presence heartbeat record for an active collaborator in a hosted project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceEntry {
    pub user: String,
    pub active_workset: Option<String>,
    pub active_view: Option<String>,
    pub last_heartbeat_s: u64,
    pub expires_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatPresenceInput {
    #[serde(default)]
    pub active_workset: Option<String>,
    #[serde(default)]
    pub active_view: Option<String>,
    #[serde(default = "default_presence_ttl_s")]
    pub ttl_s: u64,
}

fn default_presence_ttl_s() -> u64 {
    60
}

/// Aggregate non-PII server telemetry snapshot rendered in Prometheus text exposition format.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMetricsSnapshot {
    pub projects_total: usize,
    pub active_leases_total: usize,
    pub open_issues_total: usize,
    pub transmittals_total: usize,
    pub active_presence_total: usize,
    pub webhook_pending: usize,
    pub webhook_in_flight: usize,
    pub webhook_delivered: usize,
    pub webhook_dead_letter: usize,
    pub oidc_providers_configured: usize,
    pub uptime_seconds: u64,
}

impl ServerMetricsSnapshot {
    /// Renders metrics in strict Prometheus text exposition format (`0.0.4`, zero PII).
    pub fn render_prometheus(&self) -> String {
        format!(
            "# HELP revcraft_projects_total Total hosted BIM projects in central store.\n\
             # TYPE revcraft_projects_total gauge\n\
             revcraft_projects_total {}\n\
             # HELP revcraft_active_leases_total Currently active non-expired workset leases.\n\
             # TYPE revcraft_active_leases_total gauge\n\
             revcraft_active_leases_total {}\n\
             # HELP revcraft_open_issues_total Open or in-progress coordination issues across projects.\n\
             # TYPE revcraft_open_issues_total gauge\n\
             revcraft_open_issues_total {}\n\
             # HELP revcraft_transmittals_total Formal ISO 19650 transmittal packages issued.\n\
             # TYPE revcraft_transmittals_total gauge\n\
             revcraft_transmittals_total {}\n\
             # HELP revcraft_active_presence_total Collaborators with active non-expired presence heartbeats.\n\
             # TYPE revcraft_active_presence_total gauge\n\
             revcraft_active_presence_total {}\n\
             # HELP revcraft_webhook_deliveries Outbound webhook deliveries by queue status.\n\
             # TYPE revcraft_webhook_deliveries gauge\n\
             revcraft_webhook_deliveries{{status=\"pending\"}} {}\n\
             revcraft_webhook_deliveries{{status=\"in_flight\"}} {}\n\
             revcraft_webhook_deliveries{{status=\"delivered\"}} {}\n\
             revcraft_webhook_deliveries{{status=\"dead_letter\"}} {}\n\
             # HELP revcraft_oidc_providers_configured Configured enterprise OIDC/JWKS identity providers.\n\
             # TYPE revcraft_oidc_providers_configured gauge\n\
             revcraft_oidc_providers_configured {}\n\
             # HELP revcraft_uptime_seconds Server process uptime in seconds.\n\
             # TYPE revcraft_uptime_seconds counter\n\
             revcraft_uptime_seconds {}\n",
            self.projects_total,
            self.active_leases_total,
            self.open_issues_total,
            self.transmittals_total,
            self.active_presence_total,
            self.webhook_pending,
            self.webhook_in_flight,
            self.webhook_delivered,
            self.webhook_dead_letter,
            self.oidc_providers_configured,
            self.uptime_seconds,
        )
    }
}

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    if a <= b { (a.to_string(), b.to_string()) } else { (b.to_string(), a.to_string()) }
}

fn validate_clash_fingerprint(raw: &str) -> Result<String, WorkshareError> {
    let trimmed = check_clean_single_line("fingerprint", raw, 260)?;
    let Some((a, b)) = trimmed.split_once("::") else {
        return Err(WorkshareError::InvalidInput("fingerprint must have canonical `element_a::element_b` format".to_string()));
    };
    if a.is_empty() || b.is_empty() || b.contains("::") || a == b {
        return Err(WorkshareError::InvalidInput(
            "fingerprint must contain two distinct non-empty element IDs separated by `::`".to_string(),
        ));
    }
    let (ca, cb) = canonical_pair(a, b);
    Ok(format!("{ca}::{cb}"))
}

fn rule_matches_pair(rule: &ClashExclusionRule, ea: &ElementRecord, eb: &ElementRecord) -> bool {
    let ws_match = match (&rule.workset_a, &rule.workset_b) {
        (Some(wa), Some(wb)) => (ea.workset == *wa && eb.workset == *wb) || (ea.workset == *wb && eb.workset == *wa),
        (None, None) => true,
        _ => false,
    };
    let cat_match = match (&rule.category_a, &rule.category_b) {
        (Some(ca), Some(cb)) => (ea.category == *ca && eb.category == *cb) || (ea.category == *cb && eb.category == *ca),
        (None, None) => true,
        _ => false,
    };
    ws_match && cat_match
}

fn compute_transmittal_manifest_sha256(
    title: &str,
    cover_note: &str,
    purpose_code: &str,
    snapshot_digests: &[(String, String)],
    submittal_digests: &[(String, String)],
    artifact_digests: &[(String, String)],
    recipients: &[String],
) -> String {
    use std::fmt::Write as _;
    let mut ctx = Context::new(&SHA256);
    ctx.update(b"revcraft-transmittal-v1\n");
    ctx.update(title.as_bytes());
    ctx.update(b"\n");
    ctx.update(cover_note.as_bytes());
    ctx.update(b"\n");
    ctx.update(purpose_code.as_bytes());
    ctx.update(b"\n");
    for (tag, sha) in snapshot_digests {
        ctx.update(b"snap:");
        ctx.update(tag.as_bytes());
        ctx.update(b"=");
        ctx.update(sha.as_bytes());
        ctx.update(b"\n");
    }
    for (sid, desc) in submittal_digests {
        ctx.update(b"sub:");
        ctx.update(sid.as_bytes());
        ctx.update(b"=");
        ctx.update(desc.as_bytes());
        ctx.update(b"\n");
    }
    for (aid, sha) in artifact_digests {
        ctx.update(b"art:");
        ctx.update(aid.as_bytes());
        ctx.update(b"=");
        ctx.update(sha.as_bytes());
        ctx.update(b"\n");
    }
    for r in recipients {
        ctx.update(b"rcpt:");
        ctx.update(r.as_bytes());
        ctx.update(b"\n");
    }
    let digest = ctx.finish();
    let mut hex = String::with_capacity(64);
    for b in digest.as_ref() {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

impl CentralHub {
    /// Adds a clash matrix exclusion rule (`Editor` or `Admin`) and records it in the audit chain.
    pub fn add_clash_exclusion_rule(
        &mut self,
        project_id: &str,
        actor: &str,
        input: CreateClashExclusionRuleInput,
        now_s: u64,
    ) -> Result<ClashExclusionRule, WorkshareError> {
        let reason = check_clean_text("reason", &input.reason, MAX_TEXT_FIELD_LEN, false)?;
        let ws_pair = match (input.workset_a, input.workset_b) {
            (Some(a), Some(b)) => {
                let ca = check_clean_single_line("workset_a", &a, 128)?;
                let cb = check_clean_single_line("workset_b", &b, 128)?;
                if ca == cb {
                    return Err(WorkshareError::InvalidInput("workset_a and workset_b must be distinct".to_string()));
                }
                let (lo, hi) = canonical_pair(&ca, &cb);
                Some((lo, hi))
            }
            (None, None) => None,
            _ => {
                return Err(WorkshareError::InvalidInput(
                    "workset_a and workset_b must either both be provided or both omitted".to_string(),
                ));
            }
        };
        let cat_pair = match (input.category_a, input.category_b) {
            (Some(a), Some(b)) => {
                let ca = check_clean_single_line("category_a", &a, 128)?;
                let cb = check_clean_single_line("category_b", &b, 128)?;
                let (lo, hi) = canonical_pair(&ca, &cb);
                Some((lo, hi))
            }
            (None, None) => None,
            _ => {
                return Err(WorkshareError::InvalidInput(
                    "category_a and category_b must either both be provided or both omitted".to_string(),
                ));
            }
        };
        if ws_pair.is_none() && cat_pair.is_none() {
            return Err(WorkshareError::InvalidInput("exclusion rule must specify at least a workset pair or a category pair".to_string()));
        }

        let prev = self.projects.get(project_id).cloned();
        let rule =
            {
                let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
                proj.require_role(actor, Role::can_edit, "add clash exclusion rule")?;
                if proj.clash_exclusion_rules.len() >= MAX_CLASH_EXCLUSION_RULES {
                    return Err(WorkshareError::InvalidInput(format!("clash exclusion rule limit {MAX_CLASH_EXCLUSION_RULES} reached")));
                }
                if let Some((ref wa, ref wb)) = ws_pair {
                    if !proj.worksets.contains_key(wa) {
                        return Err(WorkshareError::WorksetNotFound(wa.clone()));
                    }
                    if !proj.worksets.contains_key(wb) {
                        return Err(WorkshareError::WorksetNotFound(wb.clone()));
                    }
                }
                let cand_ws_a = ws_pair.as_ref().map(|(a, _)| a.clone());
                let cand_ws_b = ws_pair.as_ref().map(|(_, b)| b.clone());
                let cand_cat_a = cat_pair.as_ref().map(|(a, _)| a.clone());
                let cand_cat_b = cat_pair.as_ref().map(|(_, b)| b.clone());
                if proj.clash_exclusion_rules.values().any(|r| {
                    r.workset_a == cand_ws_a && r.workset_b == cand_ws_b && r.category_a == cand_cat_a && r.category_b == cand_cat_b
                }) {
                    return Err(WorkshareError::Conflict("an identical clash exclusion rule already exists".to_string()));
                }
                let id = next_id(proj, "CXR");
                let rule = ClashExclusionRule {
                    id: id.clone(),
                    workset_a: cand_ws_a,
                    workset_b: cand_ws_b,
                    category_a: cand_cat_a,
                    category_b: cand_cat_b,
                    reason,
                    created_by: actor.to_string(),
                    created_at_s: now_s,
                };
                proj.clash_exclusion_rules.insert(id.clone(), rule.clone());
                append_audit_chain(proj, actor, "clash_exclusion_rule_added", id, now_s);
                rule
            };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(rule)
    }

    /// Lists all configured clash matrix exclusion rules (`Reviewer`, `Editor`, or `Admin`).
    pub fn list_clash_exclusion_rules(&self, project_id: &str, actor: &str) -> Result<Vec<ClashExclusionRule>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list clash exclusion rules")?;
        Ok(proj.clash_exclusion_rules.values().cloned().collect())
    }

    /// Deletes a clash exclusion rule (`Editor` or `Admin`) and records it in the audit chain.
    pub fn delete_clash_exclusion_rule(&mut self, project_id: &str, actor: &str, rule_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "delete clash exclusion rule")?;
            if proj.clash_exclusion_rules.remove(rule_id).is_none() {
                return Err(WorkshareError::NotFound(format!("clash exclusion rule `{rule_id}` not found")));
            }
            append_audit_chain(proj, actor, "clash_exclusion_rule_deleted", rule_id.to_string(), now_s);
        }
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }

    /// Sets or updates the triage status of a canonical clash fingerprint (`Reviewer`, `Editor`, or `Admin`).
    pub fn set_clash_triage(
        &mut self,
        project_id: &str,
        actor: &str,
        input: SetClashTriageInput,
        now_s: u64,
    ) -> Result<ClashTriageRecord, WorkshareError> {
        let fingerprint = validate_clash_fingerprint(&input.fingerprint)?;
        let note = check_clean_text("note", &input.note, MAX_TEXT_FIELD_LEN, true)?;
        let prev = self.projects.get(project_id).cloned();
        let rec = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "triage clash")?;
            if proj.clash_triages.len() >= MAX_CLASH_TRIAGES && !proj.clash_triages.contains_key(&fingerprint) {
                return Err(WorkshareError::InvalidInput(format!("clash triage record limit {MAX_CLASH_TRIAGES} reached")));
            }
            let rec = ClashTriageRecord {
                fingerprint: fingerprint.clone(),
                status: input.status,
                updated_by: actor.to_string(),
                updated_at_s: now_s,
                note,
            };
            proj.clash_triages.insert(fingerprint.clone(), rec.clone());
            append_audit_chain(proj, actor, "clash_triage_updated", format!("{fingerprint}:{:?}", input.status), now_s);
            rec
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(rec)
    }

    /// Computes a deterministic ACC Model Coordination-style pairwise clash matrix across all
    /// worksets in the project, applying active `ClashExclusionRule`s and persistent `ClashTriageRecord`s.
    pub fn compute_clash_matrix(&self, project_id: &str, actor: &str, tolerance_m: f64) -> Result<ClashMatrixReport, WorkshareError> {
        if !tolerance_m.is_finite() || !(0.0..=MAX_CLASH_TOLERANCE_M).contains(&tolerance_m) {
            return Err(WorkshareError::InvalidInput(format!("tolerance_m must be finite and in 0.0..={MAX_CLASH_TOLERANCE_M}")));
        }
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "compute clash matrix")?;

        let boxed: Vec<(&ElementRecord, [f64; 3], [f64; 3])> =
            proj.elements.values().filter_map(|e| extract_aabb(&e.properties).map(|(bmin, bmax)| (e, bmin, bmax))).collect();
        if boxed.len() > MAX_CLASH_ELEMENTS {
            return Err(WorkshareError::InvalidInput(format!(
                "clash matrix element count {} exceeds max limit {MAX_CLASH_ELEMENTS}",
                boxed.len()
            )));
        }

        let worksets: Vec<String> = proj.worksets.keys().cloned().collect();
        let half_tol = tolerance_m * 0.5;
        let rules: Vec<&ClashExclusionRule> = proj.clash_exclusion_rules.values().collect();
        let mut cell_map: BTreeMap<(String, String), (usize, usize, usize)> = BTreeMap::new();
        for i in 0..worksets.len() {
            for j in (i + 1)..worksets.len() {
                cell_map.insert((worksets[i].clone(), worksets[j].clone()), (0, 0, 0));
            }
        }

        let mut items: Vec<ClashMatrixItem> = Vec::new();
        let mut excluded_pairs_count: usize = 0;
        let mut truncated = false;
        let mut triage_counts: BTreeMap<ClashTriageStatus, usize> = BTreeMap::new();

        'outer: for i in 0..boxed.len() {
            for j in (i + 1)..boxed.len() {
                let (ea, min_a, max_a) = boxed[i];
                let (eb, min_b, max_b) = boxed[j];
                if ea.workset == eb.workset {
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
                if dx <= 0.0 || dy <= 0.0 || dz <= 0.0 {
                    continue;
                }
                if rules.iter().any(|r| rule_matches_pair(r, ea, eb)) {
                    excluded_pairs_count += 1;
                    continue;
                }
                if items.len() >= MAX_CLASH_FINDINGS {
                    truncated = true;
                    break 'outer;
                }
                let (elem_a, elem_b, ws_a, ws_b, cat_a, cat_b) = if ea.id <= eb.id {
                    (&ea.id, &eb.id, &ea.workset, &eb.workset, &ea.category, &eb.category)
                } else {
                    (&eb.id, &ea.id, &eb.workset, &ea.workset, &eb.category, &ea.category)
                };
                let fingerprint = format!("{elem_a}::{elem_b}");
                let status = proj.clash_triages.get(&fingerprint).map_or(ClashTriageStatus::New, |t| t.status);
                *triage_counts.entry(status).or_insert(0) += 1;

                let cell_key = canonical_pair(ws_a, ws_b);
                let entry = cell_map.entry(cell_key).or_insert((0, 0, 0));
                entry.0 += 1;
                if matches!(status, ClashTriageStatus::NotAnIssue | ClashTriageStatus::Resolved) {
                    entry.2 += 1;
                } else {
                    entry.1 += 1;
                }

                items.push(ClashMatrixItem {
                    fingerprint,
                    element_a: elem_a.clone(),
                    element_b: elem_b.clone(),
                    workset_a: ws_a.clone(),
                    workset_b: ws_b.clone(),
                    category_a: cat_a.clone(),
                    category_b: cat_b.clone(),
                    overlap_volume_m3: dx * dy * dz,
                    centroid_m: [(omin[0] + omax[0]) * 0.5, (omin[1] + omax[1]) * 0.5, (omin[2] + omax[2]) * 0.5],
                    triage_status: status,
                });
            }
        }

        let cells = cell_map
            .into_iter()
            .map(|((workset_a, workset_b), (total_clashes, active_clashes, resolved_or_ignored_clashes))| ClashMatrixCell {
                workset_a,
                workset_b,
                total_clashes,
                active_clashes,
                resolved_or_ignored_clashes,
            })
            .collect();

        Ok(ClashMatrixReport {
            project_id: proj.id.clone(),
            revision: proj.revision,
            tolerance_m,
            worksets,
            cells,
            total_clashes: items.len(),
            items,
            excluded_pairs_count,
            truncated,
            triage_counts,
        })
    }

    /// Creates an immutable ISO 19650 formal transmittal package (`Admin` only) bundling
    /// published snapshots, `Published`/`Archived` submittals, and/or native artifacts with a
    /// deterministic SHA-256 manifest digest and audit-chain entry.
    pub fn create_transmittal(
        &mut self,
        project_id: &str,
        actor: &str,
        input: CreateTransmittalInput,
        now_s: u64,
    ) -> Result<TransmittalPackage, WorkshareError> {
        let title = check_clean_single_line("title", &input.title, 200)?;
        let cover_note = check_clean_text("cover_note", &input.cover_note, MAX_TEXT_FIELD_LEN, true)?;
        let purpose_code = check_clean_single_line("purpose_code", &input.purpose_code, 16)?;
        if !ALLOWED_TRANSMITTAL_PURPOSES.contains(&purpose_code.as_str()) {
            return Err(WorkshareError::InvalidInput(format!(
                "purpose_code `{purpose_code}` must be one of {}",
                ALLOWED_TRANSMITTAL_PURPOSES.join(", ")
            )));
        }

        let mut snap_set = BTreeSet::new();
        for s in input.snapshot_tags {
            snap_set.insert(check_clean_single_line("snapshot_tag", &s, 128)?);
        }
        let mut sub_set = BTreeSet::new();
        for s in input.submittal_ids {
            sub_set.insert(check_clean_single_line("submittal_id", &s, 128)?);
        }
        let mut art_set = BTreeSet::new();
        for a in input.artifact_ids {
            art_set.insert(check_clean_single_line("artifact_id", &a, 128)?);
        }
        let total_items = snap_set.len() + sub_set.len() + art_set.len();
        if total_items == 0 {
            return Err(WorkshareError::InvalidInput("transmittal must include at least one snapshot, submittal, or artifact".to_string()));
        }
        if total_items > MAX_TRANSMITTAL_ITEMS {
            return Err(WorkshareError::InvalidInput(format!(
                "transmittal item count {total_items} exceeds max limit {MAX_TRANSMITTAL_ITEMS}"
            )));
        }
        let mut rcpt_set = BTreeSet::new();
        for r in input.recipients {
            rcpt_set.insert(check_clean_single_line("recipient", &r, 128)?);
        }
        if rcpt_set.is_empty() {
            return Err(WorkshareError::InvalidInput("transmittal must specify at least one recipient".to_string()));
        }
        if rcpt_set.len() > MAX_TRANSMITTAL_RECIPIENTS {
            return Err(WorkshareError::InvalidInput(format!(
                "transmittal recipient count {} exceeds max limit {MAX_TRANSMITTAL_RECIPIENTS}",
                rcpt_set.len()
            )));
        }

        let prev = self.projects.get(project_id).cloned();
        let pkg = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "create transmittal package")?;

            let mut snap_digests = Vec::with_capacity(snap_set.len());
            for tag in &snap_set {
                let snap = proj.snapshots.get(tag).ok_or_else(|| WorkshareError::SnapshotNotFound(tag.clone()))?;
                snap_digests.push((tag.clone(), snap.sha256.clone()));
            }
            let mut sub_digests = Vec::with_capacity(sub_set.len());
            for sid in &sub_set {
                let sub = proj.submittals.get(sid).ok_or_else(|| WorkshareError::NotFound(format!("submittal `{sid}` not found")))?;
                if !matches!(sub.cde_state, CdeState::Published | CdeState::Archived) {
                    return Err(WorkshareError::Conflict(format!(
                        "submittal `{sid}` is in state `{:?}`; only Published or Archived submittals may be formally transmitted",
                        sub.cde_state
                    )));
                }
                let mut sub_arts = sub.artifact_ids.clone();
                sub_arts.sort();
                sub_digests.push((
                    sid.clone(),
                    format!(
                        "{:?}:{}:{}:{}:{}:{}",
                        sub.cde_state,
                        sub.suitability_code,
                        sub.title,
                        sub.discipline,
                        sub.snapshot_tag.as_deref().unwrap_or(""),
                        sub_arts.join(",")
                    ),
                ));
            }
            let mut art_digests = Vec::with_capacity(art_set.len());
            for aid in &art_set {
                let art = proj.artifacts.get(aid).ok_or_else(|| WorkshareError::NotFound(format!("artifact `{aid}` not found")))?;
                art_digests.push((aid.clone(), art.blob_sha256.clone()));
            }
            for r in &rcpt_set {
                if !proj.members.contains_key(r) {
                    return Err(WorkshareError::InvalidInput(format!("recipient `{r}` is not a project member")));
                }
            }

            let recipients: Vec<String> = rcpt_set.into_iter().collect();
            let manifest_sha256 = compute_transmittal_manifest_sha256(
                &title,
                &cover_note,
                &purpose_code,
                &snap_digests,
                &sub_digests,
                &art_digests,
                &recipients,
            );
            let id = next_id(proj, "TRN");
            let pkg = TransmittalPackage {
                id: id.clone(),
                title,
                cover_note,
                purpose_code,
                issued_by: actor.to_string(),
                issued_at_s: now_s,
                snapshot_tags: snap_set.into_iter().collect(),
                submittal_ids: sub_set.into_iter().collect(),
                artifact_ids: art_set.into_iter().collect(),
                recipients,
                acknowledgments: BTreeMap::new(),
                manifest_sha256,
            };
            proj.transmittals.insert(id.clone(), pkg.clone());
            append_audit_chain(proj, actor, "transmittal_created", format!("{id}:{}", pkg.manifest_sha256), now_s);
            pkg
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(pkg)
    }

    /// Acknowledges receipt of a formal transmittal package (caller must be a project member
    /// listed in `transmittal.recipients`, including `Viewer` recipients).
    pub fn acknowledge_transmittal(
        &mut self,
        project_id: &str,
        actor: &str,
        transmittal_id: &str,
        note: impl Into<String>,
        now_s: u64,
    ) -> Result<TransmittalPackage, WorkshareError> {
        let clean_note = check_clean_text("note", &note.into(), MAX_TEXT_FIELD_LEN, true)?;
        let prev = self.projects.get(project_id).cloned();
        let updated = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            if !proj.members.contains_key(actor) {
                return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "acknowledge transmittal" });
            }
            let pkg = proj
                .transmittals
                .get_mut(transmittal_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("transmittal `{transmittal_id}` not found")))?;
            if !pkg.recipients.iter().any(|r| r == actor) {
                return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "acknowledge transmittal" });
            }
            pkg.acknowledgments
                .insert(actor.to_string(), TransmittalAck { recipient: actor.to_string(), acknowledged_at_s: now_s, note: clean_note });
            let cloned = pkg.clone();
            append_audit_chain(proj, actor, "transmittal_acknowledged", transmittal_id.to_string(), now_s);
            cloned
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(updated)
    }

    /// Lists formal transmittal packages (`Viewer` sees only transmittals addressed to them;
    /// `Reviewer`/`Editor`/`Admin` see all project transmittals).
    pub fn list_transmittals(&self, project_id: &str, actor: &str) -> Result<Vec<TransmittalPackage>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let Some(role) = proj.members.get(actor).copied() else {
            return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "list transmittals" });
        };
        if role.can_read_live() {
            Ok(proj.transmittals.values().cloned().collect())
        } else {
            Ok(proj.transmittals.values().filter(|t| t.recipients.iter().any(|r| r == actor)).cloned().collect())
        }
    }

    /// Records a live collaborator presence heartbeat (`Reviewer`, `Editor`, or `Admin`),
    /// prunes expired presence entries, and returns all currently active entries.
    pub fn heartbeat_presence(
        &mut self,
        project_id: &str,
        actor: &str,
        input: HeartbeatPresenceInput,
        now_s: u64,
    ) -> Result<Vec<PresenceEntry>, WorkshareError> {
        if !(MIN_PRESENCE_TTL_S..=MAX_PRESENCE_TTL_S).contains(&input.ttl_s) {
            return Err(WorkshareError::InvalidInput(format!("ttl_s must be in {MIN_PRESENCE_TTL_S}..={MAX_PRESENCE_TTL_S}")));
        }
        let active_workset = match input.active_workset {
            Some(ref w) if !w.trim().is_empty() => Some(check_clean_single_line("active_workset", w, 128)?),
            _ => None,
        };
        let active_view = match input.active_view {
            Some(ref v) if !v.trim().is_empty() => Some(check_clean_single_line("active_view", v, 128)?),
            _ => None,
        };

        let prev = self.projects.get(project_id).cloned();
        let active = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "publish presence heartbeat")?;
            if let Some(ref ws) = active_workset
                && !proj.worksets.contains_key(ws)
            {
                return Err(WorkshareError::WorksetNotFound(ws.clone()));
            }
            proj.presence.retain(|_, entry| entry.expires_at_s > now_s);
            proj.presence.insert(
                actor.to_string(),
                PresenceEntry {
                    user: actor.to_string(),
                    active_workset,
                    active_view,
                    last_heartbeat_s: now_s,
                    expires_at_s: now_s.saturating_add(input.ttl_s),
                },
            );
            proj.presence.values().cloned().collect::<Vec<_>>()
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(active)
    }

    /// Lists currently active (non-expired) collaborators in a project (`Reviewer`, `Editor`, or `Admin`).
    pub fn list_presence(&self, project_id: &str, actor: &str, now_s: u64) -> Result<Vec<PresenceEntry>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list active presence")?;
        Ok(proj.presence.values().filter(|p| p.expires_at_s > now_s).cloned().collect())
    }
}
