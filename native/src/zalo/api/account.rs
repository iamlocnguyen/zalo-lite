//! Account, Privacy Settings, Labels, Quick Messages, and Cloud Sync Zalo APIs.
use std::collections::HashSet;

use serde_json::{json, Value};

use crate::models::{LabelItem, OwnProfile, PrivacySettings, QuickMessageItem};
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::store::IncomingMessage;
use crate::zalo::ws::normalize_ws_message_with_aliases;

/// Fetches the logged-in user's full profile (`fetchAccountInfo`).
pub fn fetch_own_profile(agent: &ureq::Agent, session: &ZaloSession) -> Result<OwnProfile, String> {
    let url = format!("{}/api/social/profile/me-v2", session.service_url("profile")?);
    let data = call_zalo_api(agent, session, "GET", &url, &[], None)?;
    let prof = data.get("profile").unwrap_or(&data);
    Ok(OwnProfile {
        user_id: value_to_string(prof.get("userId")).unwrap_or_else(|| session.uid.clone()),
        name: prof
            .get("displayName")
            .or_else(|| prof.get("zaloName"))
            .and_then(|v| v.as_str())
            .unwrap_or("Zalo User")
            .to_string(),
        bio: prof
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        phone: prof
            .get("phoneNumber")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        avatar: prof
            .get("avatar")
            .or_else(|| prof.get("avatarUrl"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Updates the account bio/status (`updateProfileBio`).
pub fn update_profile_bio(agent: &ureq::Agent, session: &ZaloSession, bio: &str) -> Result<(), String> {
    let url = format!("{}/api/social/profile/status", session.service_url("profile")?);
    let payload = json!({
        "status": bio.trim(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Fetches the user's personal QR code image URL (`getQR`).
pub fn fetch_own_qr_url(agent: &ureq::Agent, session: &ZaloSession) -> Result<String, String> {
    let url = format!("{}/api/friend/mget-qr", session.service_url("friend")?);
    let payload = json!({ "fids": [session.uid] });
    let data = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    let qr_url = data
        .get(&session.uid)
        .and_then(|v| v.as_str())
        .or_else(|| data.as_object().and_then(|m| m.values().next()).and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    if qr_url.is_empty() {
        return Err("Zalo không trả về URL mã QR cá nhân".to_string());
    }
    Ok(qr_url)
}

/// Fetches Zalo account privacy settings (`getSettings`).
pub fn fetch_account_settings(agent: &ureq::Agent, session: &ZaloSession) -> Result<PrivacySettings, String> {
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        "https://wpa.chat.zalo.me/api/setting/me",
        &[],
        Some(&json!({})),
    )?;
    let s = data.get("setting").unwrap_or(&data);
    let get_i = |keys: &[&str], default: i32| {
        keys.iter()
            .find_map(|k| s.get(*k).and_then(|v| v.as_i64()))
            .unwrap_or(i64::from(default)) as i32
    };
    Ok(PrivacySettings {
        show_online_status: get_i(&["show_online_status"], 1),
        display_seen_status: get_i(&["display_seen_status"], 1),
        receive_message: get_i(&["receive_message"], 1),
        // Zalo API returns `accept_stranger_call` / `archivedChatStatus` / `quickMessageStatus`.
        accept_call: get_i(&["accept_stranger_call", "accept_call"], 2),
        add_friend_via_phone: get_i(&["add_friend_via_phone"], 1),
        add_friend_via_qr: get_i(&["add_friend_via_qr"], 1),
        archived_chat: get_i(&["archivedChatStatus", "archived_chat"], 1),
        quick_message: get_i(&["quickMessageStatus", "quick_message"], 1),
    })
}

/// Updates a single Zalo privacy setting key with strict domain validation (`updateSettings`).
pub fn update_account_setting(
    agent: &ureq::Agent,
    session: &ZaloSession,
    key: &str,
    value: i32,
) -> Result<(), String> {
    // Normalize legacy/UI aliases onto Zalo's actual `UpdateSettingsType` wire keys.
    let wire_key = match key {
        "accept_call" => "accept_stranger_call",
        "archived_chat" => "archivedChatStatus",
        "quick_message" => "quickMessageStatus",
        other => other,
    };
    let valid = match wire_key {
        "show_online_status"
        | "display_seen_status"
        | "add_friend_via_phone"
        | "add_friend_via_qr"
        | "add_friend_via_group"
        | "add_friend_via_contact"
        | "display_on_recommend_friend"
        | "archivedChatStatus"
        | "quickMessageStatus" => matches!(value, 0 | 1),
        "view_birthday" => matches!(value, 0 | 1 | 2),
        "receive_message" => matches!(value, 1 | 2),
        "accept_stranger_call" => matches!(value, 2 | 3 | 4),
        _ => return Err(format!("Khóa cài đặt không hợp lệ: '{key}'")),
    };
    if !valid {
        return Err(format!("Giá trị {value} ngoài miền hợp lệ cho '{key}'"));
    }
    let mut map = serde_json::Map::new();
    map.insert(wire_key.to_string(), json!(value));
    let _ = call_zalo_api(
        agent,
        session,
        "GET",
        "https://wpa.chat.zalo.me/api/setting/update",
        &[],
        Some(&Value::Object(map)),
    )?;
    Ok(())
}

/// Lists conversation classification labels (`getLabels`).
pub fn fetch_labels(agent: &ureq::Agent, session: &ZaloSession) -> Result<Vec<LabelItem>, String> {
    let url = format!("{}/api/convlabel/get", session.service_url("label")?);
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        &url,
        &[],
        Some(&json!({ "imei": session.imei })),
    )?;
    let label_data = match data.get("labelData") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => data,
    };
    let mut out = Vec::new();
    if let Some(arr) = label_data.as_array() {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let color = item
                .get("color")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let conversations: Vec<String> = item
                .get("conversations")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            out.push(LabelItem {
                id,
                text,
                color,
                conversations,
            });
        }
    }
    Ok(out)
}

/// Fetches pinned conversation keys (`getPinConversations`) and parses `"u<uid>"` / `"g<gid>"` into `(thread_type, thread_id)`.
pub fn fetch_pinned_conversations(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<(i32, String)>, String> {
    let url = format!("{}/api/pinconvers/list", session.service_url("conversation")?);
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        &url,
        &[],
        Some(&json!({ "imei": session.imei })),
    )?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("conversations").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(raw) = item.as_str() {
                if let Some(gid) = raw.strip_prefix('g') {
                    if !gid.is_empty() {
                        out.push((1, gid.to_string()));
                    }
                } else if let Some(uid) = raw.strip_prefix('u') {
                    let canonical = crate::zalo::auth::canonical_thread_id(
                        0,
                        uid,
                        &session.uid,
                        &session.self_aliases,
                    );
                    if !canonical.is_empty() {
                        out.push((0, canonical));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Fetches muted conversation list (`getMute`) as `(thread_type, thread_id)` pairs that are currently active.
pub fn fetch_muted_conversations(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<(i32, String)>, String> {
    let url = format!("{}/api/social/profile/getmute", session.service_url("profile")?);
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        &url,
        &[],
        Some(&json!({ "imei": session.imei })),
    )?;
    let now_s = chrono::Utc::now().timestamp();
    let mut out = Vec::new();
    for (key, tt) in [("chatEntries", 0_i32), ("groupChatEntries", 1_i32)] {
        if let Some(arr) = data.get(key).and_then(|v| v.as_array()) {
            for entry in arr {
                let dur = entry.get("duration").and_then(|v| v.as_i64()).unwrap_or(0);
                let start = entry.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
                let active = dur < 0 || (dur > 0 && start + dur > now_s);
                if active {
                    if let Some(id) = value_to_string(entry.get("id")).filter(|s| !s.is_empty()) {
                        out.push((tt, id));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Fetches archived conversation list (`getArchivedChatList`) as `(thread_type, thread_id)` pairs.
pub fn fetch_archived_conversations(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<(i32, String)>, String> {
    let url = format!("{}/api/archivedchat/list", session.service_url("label")?);
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        &url,
        &[],
        Some(&json!({ "version": 1, "imei": session.imei })),
    )?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("items").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                if let Some(gid) = s.strip_prefix('g') {
                    out.push((1, gid.to_string()));
                } else if let Some(uid) = s.strip_prefix('u') {
                    out.push((0, uid.to_string()));
                } else if !s.is_empty() {
                    out.push((0, s.to_string()));
                }
            } else if let Some(obj) = item.as_object() {
                let id = value_to_string(obj.get("id").or_else(|| obj.get("threadId")))
                    .unwrap_or_default();
                let tt = obj
                    .get("type")
                    .or_else(|| obj.get("threadType"))
                    .and_then(|v| v.as_i64())
                    .or_else(|| {
                        obj.get("isGroup")
                            .and_then(|v| v.as_bool())
                            .map(i64::from)
                    })
                    .unwrap_or(0) as i32;
                if !id.is_empty() {
                    out.push((tt, id));
                }
            }
        }
    }
    Ok(out)
}

/// Toggles membership of `(thread_type, thread_id)` in a Zalo classification label (`updateLabels`).
pub fn toggle_conversation_label(
    agent: &ureq::Agent,
    session: &ZaloSession,
    label_id: i64,
    thread_id: &str,
) -> Result<Vec<LabelItem>, String> {
    let get_url = format!("{}/api/convlabel/get", session.service_url("label")?);
    let cur = call_zalo_api(
        agent,
        session,
        "GET",
        &get_url,
        &[],
        Some(&json!({ "imei": session.imei })),
    )?;
    let version = cur.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut label_arr: Vec<Value> = match cur.get("labelData") {
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).unwrap_or_default(),
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let tid = thread_id.trim();
    let mut found = false;
    for item in &mut label_arr {
        if item.get("id").and_then(|v| v.as_i64()) == Some(label_id) {
            found = true;
            let mut convs: Vec<String> = item
                .get("conversations")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            if let Some(pos) = convs.iter().position(|c| c == tid) {
                convs.remove(pos);
            } else {
                convs.push(tid.to_string());
            }
            if let Some(obj) = item.as_object_mut() {
                obj.insert("conversations".to_string(), json!(convs));
            }
        }
    }
    if !found {
        return Err("Không tìm thấy nhãn phân loại cần cập nhật.".to_string());
    }
    let upd_url = format!("{}/api/convlabel/update", session.service_url("label")?);
    let payload = json!({
        "labelData": Value::Array(label_arr.clone()).to_string(),
        "version": version,
        "imei": session.imei,
    });
    let upd = call_zalo_api(agent, session, "POST", &upd_url, &[], Some(&payload))?;
    let updated_val = match upd.get("labelData") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Array(label_arr)),
        Some(v) if v.is_array() => v.clone(),
        _ => Value::Array(label_arr),
    };
    let mut out = Vec::new();
    if let Some(arr) = updated_val.as_array() {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let color = item.get("color").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let conversations: Vec<String> = item
                .get("conversations")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            out.push(LabelItem {
                id,
                text,
                color,
                conversations,
            });
        }
    }
    Ok(out)
}

/// Lists saved quick-reply messages (`getQuickMessageList`).
pub fn fetch_quick_messages(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<QuickMessageItem>, String> {
    let url = format!("{}/api/quickmessage/list", session.service_url("quick_message")?);
    let payload = json!({ "version": 0, "lang": 0, "imei": session.imei });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("items").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let keyword = item
                .get("keyword")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = item
                .pointer("/message/title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id > 0 && !keyword.is_empty() {
                out.push(QuickMessageItem { id, keyword, title });
            }
        }
    }
    Ok(out)
}

/// Adds a quick-reply message (`addQuickMessage`).
pub fn add_quick_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    keyword: &str,
    title: &str,
) -> Result<(), String> {
    if keyword.trim().is_empty() || title.trim().is_empty() {
        return Err("Từ khóa và nội dung tin nhắn nhanh không được để trống".to_string());
    }
    let url = format!("{}/api/quickmessage/create", session.service_url("quick_message")?);
    let payload = json!({
        "keyword": keyword.trim(),
        "message": { "title": title.trim(), "params": "" },
        "type": 0,
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Deletes a quick-reply message by ID (`removeQuickMessage`).
pub fn remove_quick_message(agent: &ureq::Agent, session: &ZaloSession, id: i64) -> Result<(), String> {
    if id <= 0 {
        return Err("ID tin nhắn nhanh không hợp lệ".to_string());
    }
    let url = format!("{}/api/quickmessage/delete", session.service_url("quick_message")?);
    let payload = json!({ "itemIds": [id] });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Fetches recent messages from "Cloud của tôi" (`getCloudMessage`).
pub fn fetch_cloud_messages(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<(String, Vec<IncomingMessage>), String> {
    let url = format!(
        "{}/api/cm/getrecentv2",
        session.service_url("group_cloud_message")?
    );
    let payload = json!({
        "groupId": session.uid,
        "globalMsgId": "0",
        "count": 50,
        "msgIds": [],
        "imei": session.imei,
        "src": -1,
    });
    // `nretry=0` is required by `group_cloud_message/api/cm/getrecentv2`; omitting it triggers Zalo error 604.
    let data = call_zalo_api(agent, session, "GET", &url, &[("nretry", "0")], Some(&payload))?;
    let mut msgs = Vec::new();
    let arr_opt = data
        .get("groupMsgs")
        .or_else(|| data.get("msgs"))
        .or_else(|| data.get("messages"))
        .and_then(|v| v.as_array());
    if let Some(arr) = arr_opt {
        for raw in arr {
            if let Some(mut inc) = normalize_ws_message_with_aliases(raw, false, &session.uid, &session.self_aliases) {
                inc.thread_id = session.uid.clone();
                msgs.push(inc);
            }
        }
    }
    Ok((session.uid.clone(), msgs))
}

/// Paginates server-stored message history for a group via `group_cloud_message/api/cm/getrecentv2`
/// and `/api/cm/getoldv2` (`nretry=0`), stopping cleanly on empty pages, stalled/cyclic cursors,
/// `hasMore == false`, `max_pages`, or when `on_page` returns `false` (e.g. a page yielded no new rows).
pub fn fetch_group_history_pages(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    max_pages: usize,
    mut on_page: impl FnMut(&[IncomingMessage]) -> bool,
) -> Result<(), String> {
    let gid = group_id.trim();
    if gid.is_empty() || gid == "0" {
        return Err("group_id không hợp lệ cho fetch_group_history_pages".to_string());
    }
    if max_pages == 0 {
        return Ok(());
    }
    let base = session.service_url("group_cloud_message")?;
    let mut cursor = "0".to_string();
    let mut seen_cursors: HashSet<String> = HashSet::new();

    for page_idx in 0..max_pages {
        let ep = if page_idx == 0 {
            "api/cm/getrecentv2"
        } else {
            "api/cm/getoldv2"
        };
        let url = format!("{base}/{ep}");
        let payload = json!({
            "groupId": gid,
            "globalMsgId": cursor,
            "count": 50,
            "msgIds": [],
            "imei": session.imei,
            "src": -1,
        });
        // `nretry=0` is mandatory for `group_cloud_message` endpoints to prevent Zalo error 604.
        let data = call_zalo_api(agent, session, "GET", &url, &[("nretry", "0")], Some(&payload))?;
        let arr_opt = data
            .get("groupMsgs")
            .or_else(|| data.get("msgs"))
            .or_else(|| data.get("messages"))
            .and_then(|v| v.as_array());
        let Some(arr) = arr_opt else {
            break;
        };
        if arr.is_empty() {
            break;
        }

        let mut msgs = Vec::with_capacity(arr.len());
        for raw in arr {
            if let Some(mut inc) =
                normalize_ws_message_with_aliases(raw, true, &session.uid, &session.self_aliases)
            {
                inc.thread_id = gid.to_string();
                msgs.push(inc);
            }
        }
        if msgs.is_empty() || !on_page(&msgs) {
            break;
        }

        let has_more = data
            .get("hasMore")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !has_more {
            break;
        }

        let next_cursor = value_to_string(data.get("lastMsgId"))
            .or_else(|| value_to_string(data.get("lastGlobalMsgId")))
            .filter(|s| !s.is_empty() && s != "0")
            .or_else(|| {
                msgs.iter()
                    .map(|m| m.msg_id.clone())
                    .filter(|s| !s.is_empty() && s != "0")
                    .min_by_key(|s| (s.len(), s.clone()))
            });
        let Some(next) = next_cursor else {
            break;
        };
        if !seen_cursors.insert(next.clone()) || next == cursor {
            break;
        }
        cursor = next;
    }

    Ok(())
}
