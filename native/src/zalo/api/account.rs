//! Account, Privacy Settings, Labels, Quick Messages, and Cloud Sync Zalo APIs.
use std::collections::HashSet;

use serde_json::{json, Value};

use crate::models::{LabelItem, OwnProfile, OwnProfileUpdate, PrivacySettings, QuickMessageItem};
use crate::zalo::api::{call_zalo_api, resolve_zalo_envelope, sanitize_file_name};
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::crypto::encode_api_aes;
use crate::zalo::store::IncomingMessage;
use crate::zalo::ws::normalize_ws_message_with_aliases;

/// Fetches the logged-in user's full profile (`fetchAccountInfo`).
pub fn fetch_own_profile(agent: &ureq::Agent, session: &ZaloSession) -> Result<OwnProfile, String> {
    let url = format!("{}/api/social/profile/me-v2", session.service_url("profile")?);
    let data = call_zalo_api(agent, session, "GET", &url, &[], None)?;
    let prof = data.get("profile").unwrap_or(&data);
    let gender = prof
        .get("gender")
        .and_then(|v| v.as_i64())
        .map(|g| match g {
            1 | 2 => g as i32,
            _ => 0,
        })
        .unwrap_or(0);
    let dob = prof
        .get("sdob")
        .or_else(|| prof.get("dob"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let cover = prof
        .get("cover")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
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
        gender,
        dob,
        cover,
    })
}

/// Updates the signed-in user's profile fields (name, gender, dob, bio).
///
/// # Errors
/// Returns an error if `name` is empty or exceeds 40 chars, `gender` is out of `0..=2`,
/// or `dob` is non-empty and not in `YYYY-MM-DD` format.
pub fn update_own_profile(
    agent: &ureq::Agent,
    session: &ZaloSession,
    update: &OwnProfileUpdate,
) -> Result<(), String> {
    let clean_name = update.name.trim();
    if clean_name.is_empty() {
        return Err("Tên hiển thị không được để trống.".to_string());
    }
    if clean_name.chars().count() > 40 {
        return Err("Tên hiển thị tối đa 40 ký tự.".to_string());
    }
    if !matches!(update.gender, 0 | 1 | 2) {
        return Err("Giới tính không hợp lệ.".to_string());
    }
    let clean_dob = update.dob.trim();
    if !clean_dob.is_empty() && chrono::NaiveDate::parse_from_str(clean_dob, "%Y-%m-%d").is_err() {
        return Err("Ngày sinh phải theo định dạng YYYY-MM-DD.".to_string());
    }

    let profile_base = session.service_url("profile")?;
    let mut payload = serde_json::Map::new();
    payload.insert("profile".to_string(), json!({
        "name": clean_name,
        "gender": update.gender,
        "dob": clean_dob,
    }));
    payload.insert("biz".to_string(), json!({}));
    payload.insert("language".to_string(), json!(session.language));
    payload.insert("imei".to_string(), json!(session.imei));
    let upd_url = format!("{profile_base}/api/social/profile/update");
    call_zalo_api(
        agent,
        session,
        "POST",
        &upd_url,
        &[],
        Some(&Value::Object(payload)),
    )?;

    update_profile_bio(agent, session, &update.bio)?;
    Ok(())
}

/// Uploads a new profile avatar image (<= 10 MB) for the signed-in account.
pub fn update_own_avatar(
    agent: &ureq::Agent,
    session: &ZaloSession,
    raw_file_name: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("Tệp ảnh đại diện rỗng.".to_string());
    }
    if bytes.len() > 10 * 1024 * 1024 {
        return Err("Ảnh đại diện vượt quá giới hạn 10 MB.".to_string());
    }
    if image::guess_format(bytes).is_err() {
        return Err("Tệp đã chọn không phải ảnh hợp lệ (PNG/JPG/WebP).".to_string());
    }
    let file_name = sanitize_file_name(raw_file_name);
    let profile_base = session.service_url("profile")?;
    let payload = json!({
        "avatarSize": 120,
        "clientId": chrono::Utc::now().timestamp_millis(),
        "language": session.language,
        "imei": session.imei,
    });
    let enc = encode_api_aes(&session.secret_key, &payload.to_string())?;
    let ep = format!("{profile_base}/api/social/profile/avatar");
    let full_url = session.make_url(&ep, &[("params", &enc)], true)?;
    let boundary = format!("----ZaloLiteAvt{}", chrono::Utc::now().timestamp_millis());
    let mut multipart = Vec::with_capacity(bytes.len() + 256);
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(bytes);
    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let cookie_hdr = session.cookies.cookie_header_for(&full_url);
    let resp = agent
        .post(&full_url)
        .set("Origin", "https://chat.zalo.me")
        .set("Referer", "https://chat.zalo.me/")
        .set("User-Agent", &session.user_agent)
        .set("Cookie", &cookie_hdr)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&multipart)
        .map_err(|e| format!("Tải ảnh đại diện thất bại: {e}"))?;
    let body = resp.into_string().map_err(|e| format!("Đọc phản hồi avatar lỗi: {e}"))?;
    let _ = resolve_zalo_envelope(session, &body)?;
    Ok(())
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
        add_friend_via_group: get_i(&["add_friend_via_group"], 1),
        add_friend_via_contact: get_i(&["add_friend_via_contact"], 1),
        display_on_recommend_friend: get_i(&["display_on_recommend_friend"], 1),
        view_birthday: get_i(&["view_birthday"], 2),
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

fn parse_label_items(val: &Value) -> Vec<LabelItem> {
    let mut out = Vec::new();
    if let Some(arr) = val.as_array() {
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
    out
}

fn fetch_raw_labels(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<(i64, Vec<Value>), String> {
    let url = format!("{}/api/convlabel/get", session.service_url("label")?);
    let data = call_zalo_api(
        agent,
        session,
        "GET",
        &url,
        &[],
        Some(&json!({ "imei": session.imei })),
    )?;
    let version = data.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
    let arr: Vec<Value> = match data.get("labelData") {
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).unwrap_or_default(),
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    Ok((version, arr))
}

fn mutate_labels<F>(
    agent: &ureq::Agent,
    session: &ZaloSession,
    mutator: F,
) -> Result<Vec<LabelItem>, String>
where
    F: FnOnce(&mut Vec<Value>) -> Result<(), String>,
{
    let (version, mut label_arr) = fetch_raw_labels(agent, session)?;
    mutator(&mut label_arr)?;
    let upd_url = format!("{}/api/convlabel/update", session.service_url("label")?);
    let payload = json!({
        "labelData": Value::Array(label_arr.clone()).to_string(),
        "version": version,
        "imei": session.imei,
    });
    let upd = call_zalo_api(agent, session, "POST", &upd_url, &[], Some(&payload))?;
    let updated_val = match upd.get("labelData") {
        Some(Value::String(s)) => {
            serde_json::from_str::<Value>(s).unwrap_or(Value::Array(label_arr))
        }
        Some(v) if v.is_array() => v.clone(),
        _ => Value::Array(label_arr),
    };
    Ok(parse_label_items(&updated_val))
}

/// Lists conversation classification labels (`getLabels`).
pub fn fetch_labels(agent: &ureq::Agent, session: &ZaloSession) -> Result<Vec<LabelItem>, String> {
    let (_, arr) = fetch_raw_labels(agent, session)?;
    Ok(parse_label_items(&Value::Array(arr)))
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
    let tid = thread_id.trim();
    mutate_labels(agent, session, |label_arr| {
        let mut found = false;
        for item in label_arr.iter_mut() {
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
        Ok(())
    })
}

/// Creates a new conversation classification label (`createLabel`).
pub fn create_label(
    agent: &ureq::Agent,
    session: &ZaloSession,
    text: &str,
    color: &str,
) -> Result<Vec<LabelItem>, String> {
    let clean_text = text.trim();
    if clean_text.is_empty() || clean_text.chars().count() > 30 {
        return Err("Tên nhãn phải từ 1–30 ký tự.".to_string());
    }
    let clean_color = if color.trim().starts_with('#') && color.trim().len() == 7 {
        color.trim().to_string()
    } else {
        "#0068FF".to_string()
    };
    mutate_labels(agent, session, |label_arr| {
        let duplicate = label_arr.iter().any(|item| {
            item.get("text")
                .and_then(|v| v.as_str())
                .is_some_and(|t| t.trim().eq_ignore_ascii_case(clean_text))
        });
        if duplicate {
            return Err("Nhãn phân loại này đã tồn tại.".to_string());
        }
        let next_id = label_arr
            .iter()
            .filter_map(|item| item.get("id").and_then(|v| v.as_i64()))
            .max()
            .unwrap_or(0)
            + 1;
        label_arr.push(json!({
            "id": next_id,
            "text": clean_text,
            "color": clean_color,
            "conversations": [],
        }));
        Ok(())
    })
}

/// Renames or recolors an existing classification label (`renameLabel`).
pub fn rename_label(
    agent: &ureq::Agent,
    session: &ZaloSession,
    label_id: i64,
    new_text: &str,
    new_color: Option<&str>,
) -> Result<Vec<LabelItem>, String> {
    let clean_text = new_text.trim();
    if clean_text.is_empty() || clean_text.chars().count() > 30 {
        return Err("Tên nhãn phải từ 1–30 ký tự.".to_string());
    }
    mutate_labels(agent, session, |label_arr| {
        let duplicate = label_arr.iter().any(|item| {
            item.get("id").and_then(|v| v.as_i64()) != Some(label_id)
                && item
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case(clean_text))
        });
        if duplicate {
            return Err("Tên nhãn trùng với nhãn đã có.".to_string());
        }
        let mut found = false;
        for item in label_arr.iter_mut() {
            if item.get("id").and_then(|v| v.as_i64()) == Some(label_id) {
                found = true;
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("text".to_string(), json!(clean_text));
                    if let Some(col) = new_color {
                        let c = col.trim();
                        if c.starts_with('#') && c.len() == 7 {
                            obj.insert("color".to_string(), json!(c));
                        }
                    }
                }
            }
        }
        if !found {
            return Err("Không tìm thấy nhãn phân loại cần sửa.".to_string());
        }
        Ok(())
    })
}

/// Deletes an existing classification label (`deleteLabel`).
pub fn delete_label(
    agent: &ureq::Agent,
    session: &ZaloSession,
    label_id: i64,
) -> Result<Vec<LabelItem>, String> {
    mutate_labels(agent, session, |label_arr| {
        let before = label_arr.len();
        label_arr.retain(|item| item.get("id").and_then(|v| v.as_i64()) != Some(label_id));
        if label_arr.len() == before {
            return Err("Không tìm thấy nhãn phân loại cần xóa.".to_string());
        }
        Ok(())
    })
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

/// Fetches server-stored last messages across 1:1 & group conversations via
/// `/api/preloadconvers/get-last-msgs` (`commandId: 10053`, silent HTTP, 0 phone wake-up).
pub fn fetch_preload_last_messages(
    agent: &ureq::Agent,
    session: &ZaloSession,
    known_group_ids: &HashSet<String>,
) -> Result<Vec<IncomingMessage>, String> {
    let url = format!(
        "{}/api/preloadconvers/get-last-msgs",
        session.service_url("conversation")?
    );
    let payload = json!({
        "threadIdLocalMsgId": "{}",
        "imei": session.imei,
    });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut push_from_arr = |arr: &[Value], forced_group: Option<bool>| {
        for raw in arr {
            let id_to = value_to_string(raw.get("idTo")).unwrap_or_default();
            let clean_id_to = id_to.strip_prefix('g').unwrap_or(&id_to);
            let is_group = forced_group.unwrap_or_else(|| {
                raw.get("isGroup").and_then(|v| v.as_bool()).unwrap_or(false)
                    || raw.get("isGroup").and_then(|v| v.as_i64()) == Some(1)
                    || id_to.starts_with('g')
                    || known_group_ids.contains(clean_id_to)
            });
            if let Some(mut inc) = normalize_ws_message_with_aliases(
                raw,
                is_group,
                &session.uid,
                &session.self_aliases,
            ) {
                if let Some(stripped) = inc.thread_id.strip_prefix('g') {
                    if is_group && !stripped.is_empty() {
                        inc.thread_id = stripped.to_string();
                    }
                }
                let key = (inc.thread_type, inc.thread_id.clone(), inc.msg_id.clone());
                if seen.insert(key) {
                    out.push(inc);
                }
            }
        }
    };

    for (key, forced) in [
        ("msgs", Some(false)),
        ("groupMsgs", Some(true)),
        ("allmsgs", None),
        ("allMsgs", None),
    ] {
        if let Some(arr) = data.get(key).and_then(|v| v.as_array()) {
            push_from_arr(arr, forced);
        }
    }
    Ok(out)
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

/// Fetches one server-stored group history page (up to 50 messages) from `group_cloud_message`.
/// Uses `/api/cm/getrecentv2` when `cursor` is empty/`"0"` and `/api/cm/getoldv2` otherwise.
/// Returns `(messages, next_cursor, has_more)`.
pub fn fetch_group_history_page(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    cursor: &str,
) -> Result<(Vec<IncomingMessage>, Option<String>, bool), String> {
    let gid = group_id.trim();
    if gid.is_empty() || gid == "0" {
        return Err("group_id không hợp lệ cho fetch_group_history_page".to_string());
    }
    let clean_cursor = cursor.trim();
    let use_recent = clean_cursor.is_empty() || clean_cursor == "0";
    let base = session.service_url("group_cloud_message")?;
    let ep = if use_recent {
        "api/cm/getrecentv2"
    } else {
        "api/cm/getoldv2"
    };
    let url = format!("{base}/{ep}");
    let payload = json!({
        "groupId": gid,
        "globalMsgId": if use_recent { "0" } else { clean_cursor },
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
        return Ok((Vec::new(), None, false));
    };
    if arr.is_empty() {
        return Ok((Vec::new(), None, false));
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
    let has_more = data
        .get("hasMore")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let next_cursor = value_to_string(data.get("lastMsgId"))
        .or_else(|| value_to_string(data.get("lastGlobalMsgId")))
        .filter(|s| !s.is_empty() && s != "0")
        .or_else(|| {
            msgs.iter()
                .map(|m| m.msg_id.clone())
                .filter(|s| !s.is_empty() && s != "0" && s.chars().all(|c| c.is_ascii_digit()))
                .min_by_key(|s| (s.len(), s.clone()))
        });
    Ok((msgs, next_cursor, has_more))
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
    let mut cursor = "0".to_string();
    let mut seen_cursors: HashSet<String> = HashSet::new();

    for _ in 0..max_pages {
        let (msgs, next_cursor, has_more) = fetch_group_history_page(agent, session, gid, &cursor)?;
        if msgs.is_empty() || !on_page(&msgs) || !has_more {
            break;
        }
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
