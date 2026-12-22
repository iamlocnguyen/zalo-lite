//! Group Board, Notes, Polls, and Reminders Zalo APIs.
use serde_json::{json, Value};

use crate::models::{BoardItem, PollOptionItem, ReminderItem};
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::{value_to_string, ZaloSession};

/// Calls a board/reminder GET endpoint and falls back gracefully on Zalo's `error (-1)`
/// (trying `objectData`-wrapped params once when `try_wrap_object_data` is true, and returning
/// `Value::Null` when the group has no board/reminder shard initialized).
fn call_board_get_graceful(
    agent: &ureq::Agent,
    session: &ZaloSession,
    url: &str,
    payload: &Value,
    try_wrap_object_data: bool,
    tag: &str,
    target_id: &str,
) -> Result<Value, String> {
    match call_zalo_api(agent, session, "GET", url, &[], Some(payload)) {
        Ok(d) => Ok(d),
        Err(first_err) if first_err.contains("error (-1)") => {
            let final_err = if try_wrap_object_data {
                let wrapped = json!({ "objectData": payload.to_string() });
                match call_zalo_api(agent, session, "GET", url, &[], Some(&wrapped)) {
                    Ok(d) => return Ok(d),
                    Err(second_err) => second_err,
                }
            } else {
                first_err
            };
            if !final_err.contains("error (-1)") {
                crate::append_error_log(
                    "board",
                    &format!("{tag}(-1) target={target_id}: {final_err}"),
                );
                return Err(final_err);
            }
            // Group board `-1` is logged once for diagnostics; 1-on-1 peers without a board shard are normal.
            if try_wrap_object_data {
                crate::append_error_log(
                    "board",
                    &format!("{tag}(-1) target={target_id}: {final_err}"),
                );
            }
            Ok(Value::Null)
        }
        Err(e) => Err(e),
    }
}

/// Lists pinned notes & polls on a group board (`getListBoard`).
pub fn get_group_board(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
) -> Result<Vec<BoardItem>, String> {
    let url = format!("{}/api/board/list", session.service_url("group_board")?);
    let payload = json!({
        "group_id": group_id.trim(),
        "board_type": 0,
        "page": 1,
        "count": 20,
        "last_id": 0,
        "last_type": 0,
        "imei": session.imei,
    });
    let data = call_board_get_graceful(
        agent,
        session,
        &url,
        &payload,
        true,
        "get_group_board",
        group_id,
    )?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("items").and_then(|v| v.as_array()) {
        for item in arr {
            let board_type = item.get("boardType").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let d = item.get("data").unwrap_or(&Value::Null);
            let id = value_to_string(d.get("poll_id").or_else(|| d.get("id"))).unwrap_or_default();
            let created_at = d
                .get("created_time")
                .or_else(|| d.get("createTime"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if board_type == 3 {
                // Poll
                let question = d.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let closed = d.get("closed").and_then(|v| v.as_bool()).unwrap_or(false);
                let allow_multi = d
                    .get("allow_multi_choices")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let mut options = Vec::new();
                if let Some(opts) = d.get("options").and_then(|v| v.as_array()) {
                    for o in opts {
                        options.push(PollOptionItem {
                            option_id: o.get("option_id").and_then(|v| v.as_i64()).unwrap_or(0),
                            content: o.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            votes: o.get("votes").and_then(|v| v.as_i64()).unwrap_or(0),
                            voted: o.get("voted").and_then(|v| v.as_bool()).unwrap_or(false),
                        });
                    }
                }
                out.push(BoardItem {
                    board_type,
                    id,
                    title: question,
                    created_at,
                    closed,
                    allow_multi_choices: allow_multi,
                    sender_name: d
                        .get("creator_name")
                        .or_else(|| d.get("creatorName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    msg_id: String::new(),
                    options,
                });
            } else {
                // Note / Topic (board_type == 1) or Pinned Message (board_type == 2)
                let params_val = match d.get("params") {
                    Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                    Some(v) => v.clone(),
                    None => Value::Null,
                };
                let title = params_val
                    .get("title")
                    .or_else(|| params_val.get("msg"))
                    .or_else(|| d.get("title"))
                    .or_else(|| d.get("msg"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let sender_name = params_val
                    .get("senderName")
                    .or_else(|| params_val.get("dName"))
                    .or_else(|| d.get("creatorName"))
                    .or_else(|| d.get("senderName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let msg_id = value_to_string(
                    params_val
                        .get("globalMsgId")
                        .or_else(|| params_val.get("msgId"))
                        .or_else(|| params_val.get("clientId"))
                        .or_else(|| d.get("globalMsgId"))
                        .or_else(|| d.get("msgId")),
                )
                .unwrap_or_default();
                out.push(BoardItem {
                    board_type,
                    id,
                    title,
                    created_at,
                    closed: false,
                    allow_multi_choices: false,
                    sender_name,
                    msg_id,
                    options: Vec::new(),
                });
            }
        }
    }
    Ok(out)
}

/// Creates a group note (`createNote`).
pub fn create_group_note(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    title: &str,
    pin_act: bool,
) -> Result<(), String> {
    if group_id.trim().is_empty() || title.trim().is_empty() {
        return Err("Thiếu mã nhóm hoặc nội dung ghi chú".to_string());
    }
    let url = format!("{}/api/board/topic/createv2", session.service_url("group_board")?);
    let payload = json!({
        "grid": group_id.trim(),
        "type": 0,
        "color": -16777216,
        "emoji": "",
        "startTime": -1,
        "duration": -1,
        "params": json!({ "title": title.trim() }).to_string(),
        "repeat": 0,
        "src": 1,
        "imei": session.imei,
        "pinAct": i32::from(pin_act),
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Creates a group poll (`createPoll`) with configurable multi-choice, add-option, and anonymity flags.
#[allow(clippy::too_many_arguments)]
pub fn create_poll_ex(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    question: &str,
    options: &[String],
    allow_multi_choices: bool,
    allow_add_new_option: bool,
    is_anonymous: bool,
    pin_act: bool,
) -> Result<(), String> {
    let clean_opts: Vec<&str> = options.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if question.trim().is_empty() || clean_opts.len() < 2 {
        return Err("Bình chọn cần câu hỏi và ít nhất 2 lựa chọn".to_string());
    }
    let url = format!("{}/api/poll/create", session.service_url("group")?);
    let payload = json!({
        "group_id": group_id.trim(),
        "question": question.trim(),
        "options": clean_opts,
        "expired_time": 0,
        "pinAct": pin_act,
        "allow_multi_choices": allow_multi_choices,
        "allow_add_new_option": allow_add_new_option,
        "is_hide_vote_preview": false,
        "is_anonymous": is_anonymous,
        "poll_type": 0,
        "src": 1,
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Fetches detailed state and option counts for a single poll (`getPollDetail`).
pub fn get_poll_detail(
    agent: &ureq::Agent,
    session: &ZaloSession,
    poll_id: i64,
) -> Result<BoardItem, String> {
    if poll_id <= 0 {
        return Err("pollId không hợp lệ".to_string());
    }
    let url = format!("{}/api/poll/detail", session.service_url("group")?);
    let payload = json!({ "poll_id": poll_id, "imei": session.imei });
    let d = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let question = d.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let closed = d.get("closed").and_then(|v| v.as_bool()).unwrap_or(false);
    let allow_multi = d
        .get("allow_multi_choices")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let created_at = d
        .get("created_time")
        .or_else(|| d.get("createTime"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let mut options = Vec::new();
    if let Some(opts) = d.get("options").and_then(|v| v.as_array()) {
        for o in opts {
            options.push(PollOptionItem {
                option_id: o.get("option_id").and_then(|v| v.as_i64()).unwrap_or(0),
                content: o.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                votes: o.get("votes").and_then(|v| v.as_i64()).unwrap_or(0),
                voted: o.get("voted").and_then(|v| v.as_bool()).unwrap_or(false),
            });
        }
    }
    Ok(BoardItem {
        board_type: 3,
        id: poll_id.to_string(),
        title: question,
        created_at,
        closed,
        allow_multi_choices: allow_multi,
        sender_name: String::new(),
        msg_id: String::new(),
        options,
    })
}

/// Pins a chat message in either a group (`boardType = 2`, `/api/board/topic/createv2`)
/// or a 1-on-1 conversation (`/api/board/oneone/create`).
#[allow(clippy::too_many_arguments)]
pub fn pin_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    msg_id: &str,
    sender_id: &str,
    sender_name: &str,
    text: &str,
    ts: i64,
) -> Result<(), String> {
    if thread_id.trim().is_empty() || msg_id.trim().is_empty() {
        return Err("Thiếu mã hội thoại hoặc mã tin nhắn cần ghim".to_string());
    }
    let preview: String = text.trim().chars().take(180).collect();
    let title_text = if preview.is_empty() { "[Tin nhắn]" } else { &preview };
    if thread_type == 1 {
        let url = format!("{}/api/board/topic/createv2", session.service_url("group_board")?);
        let params_json = json!({
            "title": title_text,
            "msg": preview,
            "globalMsgId": msg_id.trim(),
            "msgId": msg_id.trim(),
            "senderUid": sender_id.trim(),
            "senderName": sender_name.trim(),
            "ts": ts,
        })
        .to_string();
        let payload = json!({
            "grid": thread_id.trim(),
            "type": 2,
            "color": -16777216,
            "emoji": "",
            "startTime": -1,
            "duration": -1,
            "params": params_json,
            "repeat": 0,
            "src": 1,
            "imei": session.imei,
            "pinAct": 1,
        });
        let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
        return Ok(());
    }

    // 1-on-1 pinned message via `/api/board/oneone/create`
    let wire_uid = session.resolve_wire_thread_id(0, thread_id)?;
    let url = format!("{}/api/board/oneone/create", session.service_url("group_board")?);
    let obj = json!({
        "uid": wire_uid,
        "type": 2,
        "color": -16777216,
        "emoji": "",
        "startTime": -1,
        "duration": -1,
        "repeat": 0,
        "src": 1,
        "params": {
            "title": title_text,
            "msg": preview,
            "globalMsgId": msg_id.trim(),
            "msgId": msg_id.trim(),
            "senderUid": sender_id.trim(),
            "senderName": sender_name.trim(),
            "ts": ts,
            "msg_type": "webchat",
        },
    });
    let payload = json!({
        "objectData": obj.to_string(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Lists pinned messages (`board_type = 2`) for a 1-on-1 conversation via `/api/board/oneone/list`.
pub fn get_one_on_one_pins(
    agent: &ureq::Agent,
    session: &ZaloSession,
    peer_id: &str,
) -> Result<Vec<BoardItem>, String> {
    let wire_uid = session.resolve_wire_thread_id(0, peer_id)?;
    let url = format!("{}/api/board/oneone/list", session.service_url("group_board")?);
    let obj = json!({
        "uid": wire_uid,
        "board_type": 2,
        "page": 1,
        "count": 20,
        "last_id": 0,
        "last_type": 0,
    });
    let payload = json!({ "objectData": obj.to_string() });
    let data = call_board_get_graceful(
        agent,
        session,
        &url,
        &payload,
        false,
        "get_one_on_one_pins",
        peer_id,
    )?;
    let mut out = Vec::new();
    let arr_opt = data
        .as_array()
        .or_else(|| data.get("items").and_then(|v| v.as_array()));
    if let Some(arr) = arr_opt {
        for item in arr {
            let d = item.get("data").unwrap_or(item);
            let id = value_to_string(d.get("id").or_else(|| d.get("reminderId"))).unwrap_or_default();
            let params_val = match d.get("params") {
                Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                Some(v) => v.clone(),
                None => Value::Null,
            };
            let title = params_val
                .get("title")
                .or_else(|| params_val.get("msg"))
                .or_else(|| d.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if title.is_empty() && id.is_empty() {
                continue;
            }
            let sender_name = params_val
                .get("senderName")
                .or_else(|| d.get("senderName"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let msg_id = value_to_string(
                params_val
                    .get("globalMsgId")
                    .or_else(|| params_val.get("msgId"))
                    .or_else(|| d.get("globalMsgId"))
                    .or_else(|| d.get("msgId")),
            )
            .unwrap_or_default();
            let created_at = d
                .get("created_time")
                .or_else(|| d.get("createTime"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            out.push(BoardItem {
                board_type: 2,
                id,
                title,
                created_at,
                closed: false,
                allow_multi_choices: false,
                sender_name,
                msg_id,
                options: Vec::new(),
            });
        }
    }
    Ok(out)
}

/// Unpins a 1-on-1 pinned message or reminder item via `/api/board/oneone/remove`.
pub fn unpin_one_on_one_item(
    agent: &ureq::Agent,
    session: &ZaloSession,
    peer_id: &str,
    topic_id: &str,
) -> Result<(), String> {
    if peer_id.trim().is_empty() || topic_id.trim().is_empty() {
        return Err("Thiếu mã hội thoại hoặc mã mục ghim".to_string());
    }
    let wire_uid = session.resolve_wire_thread_id(0, peer_id)?;
    let url = format!("{}/api/board/oneone/remove", session.service_url("group_board")?);
    let payload = json!({
        "uid": wire_uid,
        "reminderId": topic_id.trim(),
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Unpins/removes a pinned message or group note from the board (`removeTopic`).
pub fn unpin_board_item(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    topic_id: &str,
) -> Result<(), String> {
    if group_id.trim().is_empty() || topic_id.trim().is_empty() {
        return Err("Thiếu mã nhóm hoặc mã mục ghim".to_string());
    }
    let url = format!("{}/api/board/topic/remove", session.service_url("group_board")?);
    let payload = json!({
        "grid": group_id.trim(),
        "topicId": topic_id.trim(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Votes on a poll (`votePoll`).
pub fn vote_poll(
    agent: &ureq::Agent,
    session: &ZaloSession,
    poll_id: i64,
    option_ids: &[i64],
) -> Result<(), String> {
    if poll_id <= 0 || option_ids.is_empty() {
        return Err("pollId không hợp lệ hoặc chưa chọn phương án".to_string());
    }
    let url = format!("{}/api/poll/vote", session.service_url("group")?);
    let payload = json!({
        "poll_id": poll_id,
        "option_ids": option_ids,
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Locks a poll to prevent further votes (`lockPoll`).
pub fn lock_poll(agent: &ureq::Agent, session: &ZaloSession, poll_id: i64) -> Result<(), String> {
    if poll_id <= 0 {
        return Err("pollId không hợp lệ".to_string());
    }
    let url = format!("{}/api/poll/end", session.service_url("group")?);
    let payload = json!({ "poll_id": poll_id, "imei": session.imei });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Lists reminders for a user or group thread (`getListReminder`).
pub fn get_reminders(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
) -> Result<Vec<ReminderItem>, String> {
    let base = session.service_url("group_board")?;
    let is_group = thread_type == 1;
    let url = if is_group {
        format!("{base}/api/board/listReminder")
    } else {
        format!("{base}/api/board/oneone/list")
    };
    let payload = if is_group {
        json!({ "objectData": json!({ "group_id": thread_id, "board_type": 1, "page": 1, "count": 20, "last_id": 0, "last_type": 0 }).to_string() })
    } else {
        json!({ "objectData": json!({ "uid": thread_id, "board_type": 1, "page": 1, "count": 20, "last_id": 0, "last_type": 0 }).to_string() })
    };
    let data = call_board_get_graceful(
        agent,
        session,
        &url,
        &payload,
        false,
        "get_reminders",
        thread_id,
    )?;
    let parsed = match &data {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        v => v.clone(),
    };
    let mut out = Vec::new();
    if let Some(arr) = parsed.as_array() {
        for r in arr {
            let id = value_to_string(r.get("id").or_else(|| r.get("reminderId"))).unwrap_or_default();
            let title = r
                .pointer("/params/title")
                .or_else(|| r.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let start_time = r.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
            if !id.is_empty() {
                out.push(ReminderItem { id, title, start_time });
            }
        }
    }
    Ok(out)
}

/// Creates a reminder in a user or group thread with an explicit trigger timestamp and repeat mode.
pub fn create_reminder_ex(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    title: &str,
    start_ms: i64,
    repeat: i32,
) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("Nội dung nhắc hẹn không được để trống".to_string());
    }
    let base = session.service_url("group_board")?;
    let is_group = thread_type == 1;
    let effective_start = if start_ms > 0 {
        start_ms
    } else {
        chrono::Utc::now().timestamp_millis() + 1_800_000
    };
    let (url, payload) = if is_group {
        (
            format!("{base}/api/board/topic/createv2"),
            json!({
                "grid": thread_id,
                "type": 1,
                "color": -16777216,
                "emoji": "⏰",
                "startTime": effective_start,
                "duration": -1,
                "params": json!({ "title": title.trim(), "setTitle": true }).to_string(),
                "repeat": repeat,
                "src": 1,
                "imei": session.imei,
                "pinAct": 0,
            }),
        )
    } else {
        (
            format!("{base}/api/board/oneone/create"),
            json!({
                "objectData": json!({
                    "toUid": thread_id,
                    "type": 0,
                    "color": -16777216,
                    "callInfo": {},
                    "clientId": chrono::Utc::now().timestamp_millis().to_string(),
                    "reminderId": "",
                    "emoji": "⏰",
                    "startTime": effective_start,
                    "duration": -1,
                    "params": { "title": title.trim() },
                    "needPin": false,
                    "repeat": repeat,
                    "creatorUid": session.uid,
                    "src": 1,
                }).to_string()
            }),
        )
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Creates a reminder in a user or group thread (`createReminder`, default 1 hour later).
pub fn create_reminder(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    title: &str,
) -> Result<(), String> {
    let start_ms = chrono::Utc::now().timestamp_millis() + 3_600_000;
    create_reminder_ex(agent, session, thread_type, thread_id, title, start_ms, 0)
}

/// Removes a reminder (`removeReminder`).
pub fn remove_reminder(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    reminder_id: &str,
) -> Result<(), String> {
    if reminder_id.trim().is_empty() {
        return Err("Thiếu mã nhắc hẹn".to_string());
    }
    let base = session.service_url("group_board")?;
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let is_group = thread_type == 1;
    let (url, payload) = if is_group {
        (
            format!("{base}/api/board/topic/remove"),
            json!({ "grid": wire_id, "topicId": reminder_id.trim(), "imei": session.imei }),
        )
    } else {
        (
            format!("{base}/api/board/oneone/remove"),
            json!({ "uid": wire_id, "reminderId": reminder_id.trim() }),
        )
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}
