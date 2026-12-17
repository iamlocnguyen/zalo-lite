//! Best-effort Zalo To-Do (`Giao việc`) API bridge.
//! Falls back gracefully (`Ok(None)`) when the signed-in session's `zpw_service_map_v3`
//! does not expose a `todo` service host so local SQLite persistence still works cleanly.
use serde_json::{json, Value};

use crate::models::TodoItem;
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::{value_to_string, ZaloSession};

fn todo_base_url(session: &ZaloSession) -> Option<String> {
    session
        .service_url("todo")
        .or_else(|_| session.service_url("task"))
        .ok()
}

/// Attempts to fetch To-Do items from Zalo's To-Do service if present in `service_map`.
/// Returns `Ok(None)` when no remote To-Do service host is published for the session.
pub fn fetch_remote_todos(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Option<Vec<TodoItem>>, String> {
    let Some(base) = todo_base_url(session) else {
        return Ok(None);
    };
    let url = format!("{base}/api/todo/list");
    let payload = json!({
        "imei": session.imei,
        "page": 1,
        "count": 100,
    });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    let arr = data
        .get("items")
        .or_else(|| data.get("todos"))
        .or_else(|| data.get("data"))
        .and_then(|v| v.as_array())
        .or_else(|| data.as_array());
    if let Some(items) = arr {
        for raw in items {
            let rid = value_to_string(raw.get("id").or_else(|| raw.get("todoId")))
                .unwrap_or_default();
            let title = raw
                .get("title")
                .or_else(|| raw.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if rid.is_empty() || title.is_empty() {
                continue;
            }
            let status = raw
                .get("status")
                .and_then(|v| v.as_i64())
                .map(|s| if s == 1 || s == 2 { 1 } else { 0 })
                .unwrap_or(0);
            let due_ts = raw
                .get("dueTime")
                .or_else(|| raw.get("dueDate"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let created_at_ms = raw
                .get("createdAt")
                .or_else(|| raw.get("createTime"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let updated_at_ms = raw
                .get("updatedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(created_at_ms);
            out.push(TodoItem {
                id: format!("remote_{rid}"),
                title,
                description: raw
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                thread_type: raw.get("threadType").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                thread_id: value_to_string(raw.get("threadId").or_else(|| raw.get("toId")))
                    .unwrap_or_default(),
                thread_name: String::new(),
                assignee_id: value_to_string(raw.get("assigneeId")).unwrap_or_default(),
                assignee_name: raw
                    .get("assigneeName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                creator_id: value_to_string(raw.get("creatorId")).unwrap_or_default(),
                creator_name: raw
                    .get("creatorName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                due_ts,
                status,
                created_at_ms,
                updated_at_ms,
                remote_id: rid,
            });
        }
    }
    Ok(Some(out))
}

/// Attempts to create a remote To-Do item if the session publishes a To-Do service URL.
/// Returns `Ok(Some(remote_id))` on remote creation, or `Ok(None)` for local-only fallback.
pub fn create_remote_todo(
    agent: &ureq::Agent,
    session: &ZaloSession,
    item: &TodoItem,
) -> Result<Option<String>, String> {
    let Some(base) = todo_base_url(session) else {
        return Ok(None);
    };
    let url = format!("{base}/api/todo/create");
    let mut payload = serde_json::Map::new();
    payload.insert("title".to_string(), json!(item.title));
    payload.insert("description".to_string(), json!(item.description));
    payload.insert("imei".to_string(), json!(session.imei));
    if !item.assignee_id.is_empty() {
        payload.insert("assigneeIds".to_string(), json!([item.assignee_id]));
    }
    if item.due_ts > 0 {
        payload.insert("dueTime".to_string(), json!(item.due_ts));
    }
    let data = call_zalo_api(
        agent,
        session,
        "POST",
        &url,
        &[],
        Some(&Value::Object(payload)),
    )?;
    Ok(value_to_string(data.get("id").or_else(|| data.get("todoId"))))
}

/// Attempts to sync To-Do completion status (`done`) to Zalo's remote To-Do service.
pub fn update_remote_todo_status(
    agent: &ureq::Agent,
    session: &ZaloSession,
    remote_id: &str,
    done: bool,
) -> Result<(), String> {
    if remote_id.trim().is_empty() {
        return Ok(());
    }
    let Some(base) = todo_base_url(session) else {
        return Ok(());
    };
    let url = format!("{base}/api/todo/status");
    let payload = json!({
        "id": remote_id.trim(),
        "status": i32::from(done),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Attempts to delete a remote To-Do item when `remote_id` is present.
pub fn delete_remote_todo(
    agent: &ureq::Agent,
    session: &ZaloSession,
    remote_id: &str,
) -> Result<(), String> {
    if remote_id.trim().is_empty() {
        return Ok(());
    }
    let Some(base) = todo_base_url(session) else {
        return Ok(());
    };
    let url = format!("{base}/api/todo/delete");
    let payload = json!({
        "id": remote_id.trim(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}
