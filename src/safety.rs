//! Confirmation-token proposal gate, secret-redacted audit log, and undo helpers.
//!
//! Real YouTube Music account mutations (like/unlike, create/add/rm playlist)
//! and destructive non-empty playlist deletes MUST go through `SafetyGate`:
//!   1. `--propose` creates a pending token (returns exit code `4`).
//!   2. `--confirm <token>` claims and applies it strictly once (no replay).
//!   3. Every action is recorded in `audit_log` with redacted params/results.

use crate::redact::redact;
use crate::types::now_unix;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;

pub const DEFAULT_PROPOSAL_TTL_SECS: i64 = 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafetyError {
    NotFound(String),
    AlreadyHandled(String),
    Expired(String),
    Invalid(String),
    Storage(String),
}

impl SafetyError {
    pub fn code(&self) -> &'static str {
        match self {
            SafetyError::NotFound(_) => "not_found",
            SafetyError::AlreadyHandled(_) => "proposal_already_handled",
            SafetyError::Expired(_) => "proposal_expired",
            SafetyError::Invalid(_) => "invalid_argument",
            SafetyError::Storage(_) => "storage_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            SafetyError::NotFound(_) => 5,
            SafetyError::Invalid(_) => 2,
            _ => 1,
        }
    }
}

impl std::fmt::Display for SafetyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SafetyError::NotFound(m)
            | SafetyError::AlreadyHandled(m)
            | SafetyError::Expired(m)
            | SafetyError::Invalid(m)
            | SafetyError::Storage(m) => write!(f, "{}", redact(m)),
        }
    }
}

impl std::error::Error for SafetyError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub token: String,
    pub action: String,
    pub target_json: String,
    pub reason: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub result_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: i64,
    pub actor: String,
    pub action: String,
    pub params_min: String,
    pub undo_payload: Option<String>,
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UndoAction {
    SetVolume {
        prev: u8,
    },
    SetSpeed {
        prev: f32,
    },
    SetEq {
        prev: String,
    },
    SetNormalize {
        prev: bool,
    },
    SetCrossfade {
        prev: f32,
    },
    RestoreQueue {
        item_ids: Vec<i64>,
        current_item_id: Option<i64>,
        position_secs: f64,
    },
    RemoveQueueItem {
        item_id: i64,
    },
    RestorePlaylist {
        playlist_id: i64,
        name: String,
        track_ids: Vec<String>,
    },
    DeletePlaylist {
        playlist_id: i64,
    },
}

pub struct SafetyGate;

impl SafetyGate {
    /// Generate a 16-byte random hex token using OS `/dev/urandom`.
    pub fn generate_token() -> String {
        let mut buf = [0u8; 16];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut buf);
        } else {
            let ts = now_unix() as u128;
            let pid = std::process::id() as u128;
            for (i, b) in buf.iter_mut().enumerate() {
                *b = ((ts ^ (pid << 16)).wrapping_shr((i % 8) as u32 * 8) as u8) ^ (i as u8 * 37);
            }
        }
        let mut out = String::with_capacity(32);
        for b in buf {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    pub fn create_proposal(
        conn: &Connection,
        action: &str,
        target_json: &str,
        reason: &str,
        ttl_secs: i64,
    ) -> Result<Proposal, SafetyError> {
        let token = Self::generate_token();
        let now = now_unix();
        let expires_at = now + ttl_secs.max(1);
        let safe_target = redact(target_json);
        let safe_reason = redact(reason);
        conn.execute(
            "INSERT INTO proposals (token, action, target_json, reason, status, created_at, expires_at, result_json)
             VALUES (?1,?2,?3,?4,'pending',?5,?6,NULL)",
            params![token, action, safe_target, safe_reason, now, expires_at],
        )
        .map_err(|e| SafetyError::Storage(e.to_string()))?;
        Ok(Proposal {
            token,
            action: action.to_string(),
            target_json: safe_target,
            reason: safe_reason,
            status: "pending".to_string(),
            created_at: now,
            expires_at,
            result_json: None,
        })
    }

    pub fn list_proposals(
        conn: &Connection,
        status_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Proposal>, SafetyError> {
        let lim = limit.max(1) as i64;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Proposal> {
            Ok(Proposal {
                token: r.get(0)?,
                action: r.get(1)?,
                target_json: r.get(2)?,
                reason: r.get(3)?,
                status: r.get(4)?,
                created_at: r.get(5)?,
                expires_at: r.get(6)?,
                result_json: r.get(7)?,
            })
        };
        let mut out = Vec::new();
        if let Some(status) = status_filter {
            let mut stmt = conn
                .prepare(
                    "SELECT token, action, target_json, reason, status, created_at, expires_at, result_json
                     FROM proposals WHERE status = ?1 ORDER BY created_at DESC LIMIT ?2",
                )
                .map_err(|e| SafetyError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![status, lim], map_row)
                .map_err(|e| SafetyError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SafetyError::Storage(e.to_string()))?);
            }
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT token, action, target_json, reason, status, created_at, expires_at, result_json
                     FROM proposals ORDER BY created_at DESC LIMIT ?1",
                )
                .map_err(|e| SafetyError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![lim], map_row)
                .map_err(|e| SafetyError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SafetyError::Storage(e.to_string()))?);
            }
        }
        Ok(out)
    }

    pub fn claim_for_apply(conn: &Connection, token: &str) -> Result<Proposal, SafetyError> {
        Self::claim_for_apply_at(conn, token, now_unix())
    }

    pub fn claim_for_apply_at(
        conn: &Connection,
        token: &str,
        now: i64,
    ) -> Result<Proposal, SafetyError> {
        let row: Option<Proposal> = conn
            .query_row(
                "SELECT token, action, target_json, reason, status, created_at, expires_at, result_json
                 FROM proposals WHERE token = ?1",
                params![token],
                |r| {
                    Ok(Proposal {
                        token: r.get(0)?,
                        action: r.get(1)?,
                        target_json: r.get(2)?,
                        reason: r.get(3)?,
                        status: r.get(4)?,
                        created_at: r.get(5)?,
                        expires_at: r.get(6)?,
                        result_json: r.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        let prop = row.ok_or_else(|| SafetyError::NotFound(format!("unknown token: {token}")))?;
        if prop.status != "pending" {
            return Err(SafetyError::AlreadyHandled(format!(
                "proposal {token} is already '{}'",
                prop.status
            )));
        }
        if now > prop.expires_at {
            let _ = conn.execute(
                "UPDATE proposals SET status = 'expired' WHERE token = ?1 AND status = 'pending'",
                params![token],
            );
            return Err(SafetyError::Expired(format!("proposal {token} expired")));
        }
        let changed = conn
            .execute(
                "UPDATE proposals SET status = 'applying' WHERE token = ?1 AND status = 'pending'",
                params![token],
            )
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        if changed != 1 {
            return Err(SafetyError::AlreadyHandled(format!(
                "proposal {token} was already claimed"
            )));
        }
        Ok(prop)
    }

    pub fn mark_applied(
        conn: &Connection,
        token: &str,
        result_json: &str,
    ) -> Result<(), SafetyError> {
        let safe = redact(result_json);
        let changed = conn
            .execute(
                "UPDATE proposals SET status = 'applied', result_json = ?1 WHERE token = ?2",
                params![safe, token],
            )
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        if changed == 0 {
            return Err(SafetyError::NotFound(format!("unknown token: {token}")));
        }
        Ok(())
    }

    pub fn reject_proposal(conn: &Connection, token: &str) -> Result<(), SafetyError> {
        let changed = conn
            .execute(
                "UPDATE proposals SET status = 'rejected' WHERE token = ?1 AND status = 'pending'",
                params![token],
            )
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        if changed == 0 {
            return Err(SafetyError::AlreadyHandled(format!(
                "proposal {token} not found or not pending"
            )));
        }
        Ok(())
    }

    /// Standard CLI exit-code-4 envelope for unconfirmed gated mutations.
    pub fn confirmation_required_error(action: &str, token: &str) -> Value {
        json!({
            "ok": false,
            "error": {
                "code": "confirmation_required",
                "message": format!("action '{action}' requires confirmation; re-run with --confirm {token}"),
                "retryable": false
            },
            "proposal_token": token
        })
    }

    pub fn record_audit(
        conn: &Connection,
        actor: &str,
        action: &str,
        params_min: &str,
        undo_payload: Option<&UndoAction>,
        result: Option<&str>,
    ) -> Result<i64, SafetyError> {
        let safe_params = redact(params_min);
        let safe_result = result.map(redact);
        let undo_json = undo_payload.map(|u| serde_json::to_string(u).unwrap_or_default());
        conn.execute(
            "INSERT INTO audit_log (ts, actor, action, params_min, undo_payload, result)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                now_unix(),
                actor,
                action,
                safe_params,
                undo_json,
                safe_result
            ],
        )
        .map_err(|e| SafetyError::Storage(e.to_string()))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_audit(conn: &Connection, limit: usize) -> Result<Vec<AuditEntry>, SafetyError> {
        let mut stmt = conn
            .prepare(
                "SELECT id, ts, actor, action, params_min, undo_payload, result
                 FROM audit_log ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit.max(1) as i64], |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    actor: r.get(2)?,
                    action: r.get(3)?,
                    params_min: r.get(4)?,
                    undo_payload: r.get(5)?,
                    result: r.get(6)?,
                })
            })
            .map_err(|e| SafetyError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SafetyError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn get_undo_target(
        conn: &Connection,
        audit_id: Option<i64>,
    ) -> Result<Option<(i64, UndoAction)>, SafetyError> {
        let row: Option<(i64, String)> = match audit_id {
            Some(id) => conn
                .query_row(
                    "SELECT id, undo_payload FROM audit_log WHERE id = ?1 AND undo_payload IS NOT NULL",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| SafetyError::Storage(e.to_string()))?,
            None => conn
                .query_row(
                    "SELECT id, undo_payload FROM audit_log WHERE undo_payload IS NOT NULL ORDER BY id DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| SafetyError::Storage(e.to_string()))?,
        };
        let Some((id, payload)) = row else {
            return Ok(None);
        };
        let action: UndoAction = serde_json::from_str(&payload)
            .map_err(|e| SafetyError::Invalid(format!("invalid undo payload: {e}")))?;
        Ok(Some((id, action)))
    }

    pub fn mark_undone(conn: &Connection, audit_id: i64) -> Result<(), SafetyError> {
        conn.execute(
            "UPDATE audit_log SET undo_payload = NULL, result = COALESCE(result, 'ok') || ' [undone]' WHERE id = ?1",
            params![audit_id],
        )
        .map_err(|e| SafetyError::Storage(e.to_string()))?;
        Ok(())
    }
}
