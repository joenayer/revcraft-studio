//! Phase 6: ISO 19650 Formal Submittal & Approval Workflows (`WIP -> Shared -> Published -> Archived`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::phase4::{MAX_TEXT_FIELD_LEN, check_clean_single_line, check_clean_text, next_id};
use crate::phase5::append_audit_chain;
use crate::{CentralHub, Role, WorkshareError};

pub const MAX_SUBMITTAL_APPROVERS: usize = 16;
pub const MAX_SUBMITTAL_ARTIFACTS: usize = 32;

const ALLOWED_SUITABILITY_CODES: &[&str] = &["S0", "S1", "S2", "S3", "S4", "A1", "B1"];

/// ISO 19650-2 Common Data Environment (CDE) information container state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdeState {
    Wip,
    Shared,
    Published,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmittalReviewDecision {
    Approved,
    ApprovedWithComments,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmittalApproval {
    pub reviewer: String,
    pub decision: SubmittalReviewDecision,
    pub comment: String,
    pub decided_at_s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmittalRecord {
    pub id: String,
    pub title: String,
    pub description: String,
    pub discipline: String,
    pub suitability_code: String,
    pub cde_state: CdeState,
    pub snapshot_tag: Option<String>,
    pub artifact_ids: Vec<String>,
    pub submitted_by: String,
    pub submitted_at_s: u64,
    pub required_approvers: Vec<String>,
    pub approvals: BTreeMap<String, SubmittalApproval>,
    pub published_by: Option<String>,
    pub published_at_s: Option<u64>,
    pub archived_by: Option<String>,
    pub archived_at_s: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSubmittalInput {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub discipline: String,
    #[serde(default = "default_suitability_code")]
    pub suitability_code: String,
    #[serde(default)]
    pub snapshot_tag: Option<String>,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
    pub required_approvers: Vec<String>,
    #[serde(default)]
    pub submit_for_review: bool,
}

fn default_suitability_code() -> String {
    "S3".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewSubmittalInput {
    pub decision: SubmittalReviewDecision,
    #[serde(default)]
    pub comment: String,
}

fn validate_suitability_code(raw: &str) -> Result<String, WorkshareError> {
    let code = raw.trim().to_ascii_uppercase();
    if !ALLOWED_SUITABILITY_CODES.contains(&code.as_str()) {
        return Err(WorkshareError::InvalidInput(format!(
            "unsupported ISO 19650 suitability_code `{raw}` (allowed: {})",
            ALLOWED_SUITABILITY_CODES.join(", ")
        )));
    }
    Ok(code)
}

impl CentralHub {
    /// Creates an ISO 19650 submittal package in `Wip` (or immediately `Shared` when
    /// `submit_for_review` is set). Requires `Role::can_edit` (`Editor` or `Admin`).
    pub fn create_submittal(
        &mut self,
        project_id: &str,
        actor: &str,
        input: CreateSubmittalInput,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        let title = check_clean_single_line("title", &input.title, 200)?;
        let description = check_clean_text("description", &input.description, MAX_TEXT_FIELD_LEN, true)?;
        let discipline = check_clean_single_line("discipline", &input.discipline, 64)?;
        let suitability_code = validate_suitability_code(&input.suitability_code)?;
        if input.required_approvers.is_empty() || input.required_approvers.len() > MAX_SUBMITTAL_APPROVERS {
            return Err(WorkshareError::InvalidInput(format!(
                "required_approvers must contain between 1 and {MAX_SUBMITTAL_APPROVERS} members"
            )));
        }
        if input.artifact_ids.len() > MAX_SUBMITTAL_ARTIFACTS {
            return Err(WorkshareError::InvalidInput(format!("artifact_ids exceeds maximum limit {MAX_SUBMITTAL_ARTIFACTS}")));
        }
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_edit, "create submittal")?;
        if let Some(tag) = input.snapshot_tag.as_deref()
            && !proj.snapshots.contains_key(tag)
        {
            return Err(WorkshareError::SnapshotNotFound(tag.to_string()));
        }
        let mut dedup_artifacts = BTreeSet::new();
        for art_id in &input.artifact_ids {
            if !proj.artifacts.contains_key(art_id) {
                return Err(WorkshareError::NotFound(format!("artifact `{art_id}` not found")));
            }
            dedup_artifacts.insert(art_id.clone());
        }
        let mut dedup_approvers = BTreeSet::new();
        for approver in &input.required_approvers {
            let trimmed = approver.trim();
            match proj.members.get(trimmed).copied() {
                Some(role) if role.can_read_live() => {
                    dedup_approvers.insert(trimmed.to_string());
                }
                _ => {
                    return Err(WorkshareError::InvalidInput(format!(
                        "required approver `{trimmed}` must be a project Reviewer, Editor, or Admin"
                    )));
                }
            }
        }
        if dedup_approvers.is_empty() {
            return Err(WorkshareError::InvalidInput("required_approvers cannot be empty".to_string()));
        }

        let prev = self.projects.get(project_id).cloned();
        let record = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let id = next_id(proj, "SUB");
            let cde_state = if input.submit_for_review { CdeState::Shared } else { CdeState::Wip };
            let record = SubmittalRecord {
                id: id.clone(),
                title: title.clone(),
                description,
                discipline,
                suitability_code,
                cde_state,
                snapshot_tag: input.snapshot_tag,
                artifact_ids: dedup_artifacts.into_iter().collect(),
                submitted_by: actor.to_string(),
                submitted_at_s: now_s,
                required_approvers: dedup_approvers.into_iter().collect(),
                approvals: BTreeMap::new(),
                published_by: None,
                published_at_s: None,
                archived_by: None,
                archived_at_s: None,
            };
            proj.submittals.insert(id.clone(), record.clone());
            append_audit_chain(proj, actor, "submittal_created", format!("id={id} state={cde_state:?} title={title}"), now_s);
            record
        };
        if let Err(err) = self.persist() {
            if let Some(old) = prev {
                self.projects.insert(project_id.to_string(), old);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// Transitions a submittal from `Wip` to `Shared` for formal review, clearing any prior
    /// `Rejected` decisions so approvers can re-evaluate the revised submission.
    pub fn submit_submittal_for_review(
        &mut self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        let record = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "submit submittal for review")?;
            let sub = proj
                .submittals
                .get_mut(submittal_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("submittal `{submittal_id}` not found")))?;
            if sub.cde_state != CdeState::Wip {
                return Err(WorkshareError::Conflict(format!(
                    "submittal `{submittal_id}` must be in wip state to submit for review (current: {:?})",
                    sub.cde_state
                )));
            }
            sub.cde_state = CdeState::Shared;
            sub.approvals.retain(|_, a| a.decision != SubmittalReviewDecision::Rejected);
            let out = sub.clone();
            append_audit_chain(proj, actor, "submittal_shared", format!("id={submittal_id}"), now_s);
            out
        };
        if let Err(err) = self.persist() {
            if let Some(old) = prev {
                self.projects.insert(project_id.to_string(), old);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// Records a formal review decision (`Approved`, `ApprovedWithComments`, or `Rejected`) on a
    /// `Shared` submittal. Only listed `required_approvers` (with live read access) or an `Admin`
    /// may review. A `Rejected` decision returns the submittal to `Wip`.
    pub fn review_submittal(
        &mut self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        input: ReviewSubmittalInput,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        let comment = check_clean_text("comment", &input.comment, MAX_TEXT_FIELD_LEN, true)?;
        let prev = self.projects.get(project_id).cloned();
        let record = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let role = proj.require_role(actor, Role::can_read_live, "review submittal")?;
            let sub = proj
                .submittals
                .get_mut(submittal_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("submittal `{submittal_id}` not found")))?;
            if sub.cde_state != CdeState::Shared {
                return Err(WorkshareError::Conflict(format!(
                    "submittal `{submittal_id}` must be in shared state to review (current: {:?})",
                    sub.cde_state
                )));
            }
            let is_assigned = sub.required_approvers.iter().any(|a| a == actor);
            if !is_assigned && !role.can_admin() {
                return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "review submittal (not a required approver)" });
            }
            sub.approvals.insert(
                actor.to_string(),
                SubmittalApproval { reviewer: actor.to_string(), decision: input.decision, comment, decided_at_s: now_s },
            );
            if input.decision == SubmittalReviewDecision::Rejected {
                sub.cde_state = CdeState::Wip;
            }
            let out = sub.clone();
            append_audit_chain(
                proj,
                actor,
                "submittal_reviewed",
                format!("id={submittal_id} decision={:?} state={:?}", input.decision, out.cde_state),
                now_s,
            );
            out
        };
        if let Err(err) = self.persist() {
            if let Some(old) = prev {
                self.projects.insert(project_id.to_string(), old);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// Publishes an approved `Shared` submittal (`Shared -> Published`).
    /// Admin-only (`Role::can_publish`). Fails closed unless **every** `required_approver` has
    /// recorded `Approved` or `ApprovedWithComments`.
    pub fn publish_submittal(
        &mut self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        let record = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "publish submittal")?;
            let sub = proj
                .submittals
                .get_mut(submittal_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("submittal `{submittal_id}` not found")))?;
            if sub.cde_state != CdeState::Shared {
                return Err(WorkshareError::Conflict(format!(
                    "submittal `{submittal_id}` must be in shared state to publish (current: {:?})",
                    sub.cde_state
                )));
            }
            let missing: Vec<&str> = sub
                .required_approvers
                .iter()
                .filter(|approver| {
                    !matches!(
                        sub.approvals.get(approver.as_str()).map(|a| a.decision),
                        Some(SubmittalReviewDecision::Approved | SubmittalReviewDecision::ApprovedWithComments)
                    )
                })
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(WorkshareError::Conflict(format!(
                    "submittal `{submittal_id}` cannot be published: missing approvals from {}",
                    missing.join(", ")
                )));
            }
            sub.cde_state = CdeState::Published;
            if sub.suitability_code.starts_with('S') {
                sub.suitability_code = "A1".to_string();
            }
            sub.published_by = Some(actor.to_string());
            sub.published_at_s = Some(now_s);
            let out = sub.clone();
            append_audit_chain(proj, actor, "submittal_published", format!("id={submittal_id}"), now_s);
            out
        };
        if let Err(err) = self.persist() {
            if let Some(old) = prev {
                self.projects.insert(project_id.to_string(), old);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// Archives a `Published` submittal (`Published -> Archived`). Admin-only (`Role::can_publish`).
    pub fn archive_submittal(
        &mut self,
        project_id: &str,
        actor: &str,
        submittal_id: &str,
        now_s: u64,
    ) -> Result<SubmittalRecord, WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        let record = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "archive submittal")?;
            let sub = proj
                .submittals
                .get_mut(submittal_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("submittal `{submittal_id}` not found")))?;
            if sub.cde_state != CdeState::Published {
                return Err(WorkshareError::Conflict(format!(
                    "submittal `{submittal_id}` must be in published state to archive (current: {:?})",
                    sub.cde_state
                )));
            }
            sub.cde_state = CdeState::Archived;
            sub.archived_by = Some(actor.to_string());
            sub.archived_at_s = Some(now_s);
            let out = sub.clone();
            append_audit_chain(proj, actor, "submittal_archived", format!("id={submittal_id}"), now_s);
            out
        };
        if let Err(err) = self.persist() {
            if let Some(old) = prev {
                self.projects.insert(project_id.to_string(), old);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// Lists project submittals. `Viewer` sees only `Published` and `Archived` containers;
    /// `Reviewer`, `Editor`, and `Admin` see all CDE states.
    pub fn list_submittals(
        &self,
        project_id: &str,
        actor: &str,
        state_filter: Option<CdeState>,
    ) -> Result<Vec<SubmittalRecord>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let role = proj.require_role(actor, |_| true, "list submittals")?;
        Ok(proj
            .submittals
            .values()
            .filter(|s| {
                if !role.can_read_live() && !matches!(s.cde_state, CdeState::Published | CdeState::Archived) {
                    return false;
                }
                state_filter.is_none_or(|st| s.cde_state == st)
            })
            .cloned()
            .collect())
    }
}
