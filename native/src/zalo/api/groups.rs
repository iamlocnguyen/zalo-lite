//! Group management Zalo APIs (`getAllGroups`, `getGroupInfo`, `getGroupMembers`,
//! `createGroup`, `renameGroup`, `add/removeMembers`, `add/removeDeputy`, `leave/disperse`,
//! `groupLink`, `pendingMembers`, `groupInvitations`, `joinGroupByLink`).
use serde_json::{json, Value};

use crate::models::{GroupInviteItem, GroupLinkInfo, GroupMember, GroupSettingUpdate, PendingMemberItem};
use crate::zalo::api::{call_zalo_api, resolve_zalo_envelope, sanitize_file_name};
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::crypto::encode_api_aes;
use crate::zalo::store::ConversationSeed;

/// Fetches all joined groups (`getAllGroups` + batched `getGroupInfo`).
pub fn fetch_all_groups(agent: &ureq::Agent, session: &ZaloSession) -> Result<Vec<ConversationSeed>, String> {
    let base = format!("{}/api/group/getlg/v4", session.service_url("group_poll")?);
    let data = call_zalo_api(agent, session, "GET", &base, &[], None)?;
    let mut group_ids: Vec<String> = Vec::new();
    if let Some(obj) = data.get("gridVerMap").and_then(|v| v.as_object()) {
        for k in obj.keys() {
            group_ids.push(k.clone());
        }
    }
    if group_ids.is_empty() {
        return Ok(Vec::new());
    }
    fetch_groups_by_ids(agent, session, &group_ids)
}

/// Fetches group names and avatars for explicit `group_ids` in batches of 20 via `getmg-v2`.
pub fn fetch_groups_by_ids(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_ids: &[String],
) -> Result<Vec<ConversationSeed>, String> {
    if group_ids.is_empty() {
        return Ok(Vec::new());
    }
    let info_url = format!("{}/api/group/getmg-v2", session.service_url("group")?);
    let mut out = Vec::new();
    for chunk in group_ids.chunks(20) {
        let mut map = serde_json::Map::new();
        for id in chunk {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                map.insert(trimmed.to_string(), json!(0));
            }
        }
        if map.is_empty() {
            continue;
        }
        let payload = json!({ "gridVerMap": Value::Object(map).to_string() });
        if let Ok(info_data) = call_zalo_api(agent, session, "POST", &info_url, &[], Some(&payload)) {
            if let Some(grid_map) = info_data.get("gridInfoMap").and_then(|v| v.as_object()) {
                for (gid, ginfo) in grid_map {
                    let name = ginfo
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != gid)
                        .unwrap_or("")
                        .to_string();
                    let avatar = ginfo
                        .get("avt")
                        .or_else(|| ginfo.get("fullAvt"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !name.is_empty() || !avatar.is_empty() {
                        out.push(ConversationSeed {
                            thread_type: 1,
                            thread_id: gid.clone(),
                            name,
                            avatar_url: avatar,
                            is_oa: false,
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Fetches member display names for a group (`getGroupInfo` + `getUserInfo`).
pub fn fetch_group_members(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
) -> Result<Vec<GroupMember>, String> {
    let info_url = format!("{}/api/group/getmg-v2", session.service_url("group")?);
    let mut map = serde_json::Map::new();
    map.insert(group_id.to_string(), json!(0));
    let info_data = call_zalo_api(
        agent,
        session,
        "POST",
        &info_url,
        &[],
        Some(&json!({ "gridVerMap": Value::Object(map).to_string() })),
    )?;

    let mut member_ids: Vec<String> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let mut creator_id = String::new();
    let mut admin_ids = std::collections::HashSet::new();
    if let Some(g) = info_data.pointer(&format!("/gridInfoMap/{group_id}")) {
        if let Some(cid) = value_to_string(g.get("creatorId")) {
            creator_id = cid.trim().to_string();
        }
        if let Some(arr) = g.get("adminIds").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(aid) = value_to_string(Some(item)) {
                    let clean = aid.trim().to_string();
                    if !clean.is_empty() && clean != "0" {
                        admin_ids.insert(clean);
                    }
                }
            }
        }
        // Zalo increasingly leaves `memberIds` empty on closed/new groups while always returning
        // `memVerList` (`["uid_version", ...]`) or `currentMems` (`[{"id": ...}]`).
        for field in ["memVerList", "memberIds"] {
            if let Some(arr) = g.get(field).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(raw) = value_to_string(Some(item)) {
                        let uid = raw.split('_').next().unwrap_or(&raw).trim().to_string();
                        if !uid.is_empty() && uid != "0" && seen_ids.insert(uid.clone()) {
                            member_ids.push(uid);
                        }
                    }
                }
            }
        }
        if let Some(arr) = g.get("currentMems").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(uid) = value_to_string(item.get("id").or_else(|| item.get("uid"))) {
                    if !uid.is_empty() && uid != "0" && seen_ids.insert(uid.clone()) {
                        member_ids.push(uid);
                    }
                }
            }
        }
    }
    if member_ids.is_empty() {
        return Ok(Vec::new());
    }

    let seeds = super::friends::fetch_profiles_by_ids(agent, session, &member_ids)?;
    let mut members: Vec<GroupMember> = seeds
        .into_iter()
        .map(|s| {
            let role = if !creator_id.is_empty() && s.thread_id == creator_id {
                2
            } else if admin_ids.contains(&s.thread_id) {
                1
            } else {
                0
            };
            GroupMember {
                display_name: if s.name.is_empty() {
                    s.thread_id.clone()
                } else {
                    s.name
                },
                avatar_url: s.avatar_url,
                user_id: s.thread_id,
                role,
            }
        })
        .collect();
    members.sort_by(|a, b| b.role.cmp(&a.role).then_with(|| a.display_name.cmp(&b.display_name)));
    Ok(members)
}

/// Creates a new Zalo group (`createGroup`). Requires non-empty name and >= 2 members.
pub fn create_group(
    agent: &ureq::Agent,
    session: &ZaloSession,
    name: &str,
    member_ids: &[String],
) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Tên nhóm không được để trống".to_string());
    }
    if member_ids.len() < 2 {
        return Err("Cần ít nhất 2 thành viên để tạo nhóm".to_string());
    }
    let url = format!("{}/api/group/create/v2", session.service_url("group")?);
    let types: Vec<i32> = member_ids.iter().map(|_| -1).collect();
    let payload = json!({
        "clientId": chrono::Utc::now().timestamp_millis(),
        "gname": trimmed,
        "gdesc": Value::Null,
        "members": member_ids,
        "membersTypes": types,
        "nameChanged": 1,
        "createLink": 1,
        "clientLang": session.language,
        "imei": session.imei,
        "zsource": 601,
    });
    let data = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    value_to_string(data.get("groupId"))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Zalo không trả về groupId".to_string())
}

/// Updates group permission settings via Zalo's `/api/group/setting/update` endpoint.
///
/// Only non-`None` fields in `settings` are serialized (`1`/`0`), matching Zalo PC 26.12.10.
pub fn update_group_setting(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    settings: &GroupSettingUpdate,
) -> Result<(), String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("Thiếu mã nhóm".to_string());
    }
    let url = format!("{}/api/group/setting/update", session.service_url("group")?);
    let mut obj = serde_json::Map::new();
    obj.insert("grid".to_string(), json!(gid));
    obj.insert("imei".to_string(), json!(session.imei));
    if let Some(v) = settings.block_name {
        obj.insert("blockName".to_string(), json!(i32::from(v)));
    }
    if let Some(v) = settings.sign_admin_msg {
        obj.insert("signAdminMsg".to_string(), json!(i32::from(v)));
    }
    if let Some(v) = settings.join_appr {
        obj.insert("joinAppr".to_string(), json!(i32::from(v)));
    }
    if let Some(v) = settings.lock_send_msg {
        obj.insert("lockSendMsg".to_string(), json!(i32::from(v)));
    }
    if let Some(v) = settings.lock_create_post {
        obj.insert("lockCreatePost".to_string(), json!(i32::from(v)));
    }
    if let Some(v) = settings.lock_create_poll {
        obj.insert("lockCreatePoll".to_string(), json!(i32::from(v)));
    }
    let payload = Value::Object(obj);
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Renames a group (`changeGroupName`).
pub fn rename_group(agent: &ureq::Agent, session: &ZaloSession, group_id: &str, name: &str) -> Result<(), String> {
    if group_id.trim().is_empty() || name.trim().is_empty() {
        return Err("Thiếu mã nhóm hoặc tên nhóm mới".to_string());
    }
    let url = format!("{}/api/group/updateinfo", session.service_url("group")?);
    let payload = json!({
        "grid": group_id.trim(),
        "gname": name.trim(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Adds members to a group (`addUserToGroup`).
pub fn add_group_members(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    member_ids: &[String],
) -> Result<(), String> {
    if group_id.trim().is_empty() || member_ids.is_empty() {
        return Err("Thiếu mã nhóm hoặc danh sách thành viên".to_string());
    }
    let url = format!("{}/api/group/invite/v2", session.service_url("group")?);
    let types: Vec<i32> = member_ids.iter().map(|_| -1).collect();
    let payload = json!({
        "grid": group_id.trim(),
        "members": member_ids,
        "memberTypes": types,
        "imei": session.imei,
        "clientLang": session.language,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Removes members from a group (`removeUserFromGroup`).
pub fn remove_group_members(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    member_ids: &[String],
) -> Result<(), String> {
    if group_id.trim().is_empty() || member_ids.is_empty() {
        return Err("Thiếu mã nhóm hoặc danh sách thành viên".to_string());
    }
    let url = format!("{}/api/group/kickout", session.service_url("group")?);
    let payload = json!({
        "grid": group_id.trim(),
        "members": member_ids,
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Promotes or demotes a group deputy (`addGroupDeputy` / `removeGroupDeputy`).
pub fn toggle_group_deputy(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    member_id: &str,
    is_deputy: bool,
) -> Result<(), String> {
    if group_id.trim().is_empty() || member_id.trim().is_empty() {
        return Err("Thiếu mã nhóm hoặc thành viên".to_string());
    }
    let ep = if is_deputy { "add" } else { "remove" };
    let url = format!("{}/api/group/admins/{ep}", session.service_url("group")?);
    let payload = json!({
        "grid": group_id.trim(),
        "members": [member_id.trim()],
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Leaves a group (`leaveGroup`).
pub fn leave_group(agent: &ureq::Agent, session: &ZaloSession, group_id: &str) -> Result<(), String> {
    let url = format!("{}/api/group/leave", session.service_url("group")?);
    let payload = json!({
        "grids": [group_id.trim()],
        "imei": session.imei,
        "silent": 0,
        "language": session.language,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Disperses a group (`disperseGroup`).
pub fn disperse_group(agent: &ureq::Agent, session: &ZaloSession, group_id: &str) -> Result<(), String> {
    let url = format!("{}/api/group/disperse", session.service_url("group")?);
    let payload = json!({ "grid": group_id.trim(), "imei": session.imei });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Gets the group's invite link details (`getGroupLinkDetail`).
pub fn get_group_link(agent: &ureq::Agent, session: &ZaloSession, group_id: &str) -> Result<GroupLinkInfo, String> {
    let url = format!("{}/api/group/link/detail", session.service_url("group")?);
    let payload = json!({ "grid": group_id.trim(), "imei": session.imei });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let link = data.get("link").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let enabled = data.get("enabled").and_then(|v| v.as_i64()).unwrap_or(0) == 1 || !link.is_empty();
    Ok(GroupLinkInfo { enabled, link })
}

/// Enables or disables the group invite link (`enableGroupLink` / `disableGroupLink`).
pub fn toggle_group_link(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    enabled: bool,
) -> Result<GroupLinkInfo, String> {
    if enabled {
        let url = format!("{}/api/group/link/new", session.service_url("group")?);
        let payload = json!({ "grid": group_id.trim(), "imei": session.imei });
        let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
        let link = data.get("link").and_then(|v| v.as_str()).unwrap_or("").to_string();
        Ok(GroupLinkInfo { enabled: true, link })
    } else {
        let url = format!("{}/api/group/link/disable", session.service_url("group")?);
        let payload = json!({ "grid": group_id.trim() });
        let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
        Ok(GroupLinkInfo {
            enabled: false,
            link: String::new(),
        })
    }
}

/// Lists pending join requests for a group (`getPendingGroupMembers`).
pub fn get_pending_group_members(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
) -> Result<Vec<PendingMemberItem>, String> {
    let url = format!("{}/api/group/pending-mems/list", session.service_url("group")?);
    let payload = json!({ "grid": group_id.trim(), "imei": session.imei });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("users").and_then(|v| v.as_array()) {
        for u in arr {
            let uid = value_to_string(u.get("uid").or_else(|| u.get("userId"))).unwrap_or_default();
            if uid.is_empty() {
                continue;
            }
            let name = u
                .get("dpn")
                .or_else(|| u.get("displayName"))
                .and_then(|v| v.as_str())
                .unwrap_or(&uid)
                .to_string();
            out.push(PendingMemberItem {
                user_id: uid,
                display_name: name,
            });
        }
    }
    Ok(out)
}

/// Approves or rejects a pending group member (`reviewPendingMemberRequest`).
pub fn review_pending_group_member(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    member_id: &str,
    approve: bool,
) -> Result<(), String> {
    if group_id.trim().is_empty() || member_id.trim().is_empty() {
        return Err("Thiếu mã nhóm hoặc thành viên".to_string());
    }
    let url = format!("{}/api/group/pending-mems/review", session.service_url("group")?);
    let payload = json!({
        "grid": group_id.trim(),
        "members": [member_id.trim()],
        "isApprove": i32::from(approve),
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Lists pending group invitations received by the user (`getGroupInviteBoxList`).
pub fn get_group_invitations(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<GroupInviteItem>, String> {
    let url = format!("{}/api/group/inv-box/list", session.service_url("group")?);
    let payload = json!({
        "mpage": 1,
        "page": 0,
        "invPerPage": 20,
        "mcount": 10,
        "lastGroupId": Value::Null,
        "avatar_size": 120,
        "member_avatar_size": 120,
    });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("invitations").and_then(|v| v.as_array()) {
        for inv in arr {
            let ginfo = inv.get("groupInfo").unwrap_or(inv);
            let gid = value_to_string(ginfo.get("groupId").or_else(|| inv.get("groupId"))).unwrap_or_default();
            if gid.is_empty() {
                continue;
            }
            let name = ginfo
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&gid)
                .to_string();
            let total_member = ginfo.get("totalMember").and_then(|v| v.as_i64()).unwrap_or(0);
            let inviter_name = inv
                .pointer("/inviter/displayName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let avatar = ginfo
                .get("avt")
                .or_else(|| ginfo.get("fullAvt"))
                .or_else(|| ginfo.get("avatar"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.push(GroupInviteItem {
                group_id: gid,
                group_name: name,
                inviter_name,
                total_member,
                avatar,
            });
        }
    }
    Ok(out)
}

/// Accepts a group invitation (`joinGroupInviteBox`).
pub fn join_group_invitation(agent: &ureq::Agent, session: &ZaloSession, group_id: &str) -> Result<(), String> {
    let url = format!("{}/api/group/inv-box/join", session.service_url("group")?);
    let payload = json!({ "grid": group_id.trim(), "lang": session.language });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Joins a group via a `https://zalo.me/...` invite link (`joinGroupLink`).
pub fn join_group_by_link(agent: &ureq::Agent, session: &ZaloSession, link: &str) -> Result<(), String> {
    let trimmed = link.trim();
    if !trimmed.starts_with("https://zalo.me/") {
        return Err("Link nhóm phải bắt đầu bằng https://zalo.me/".to_string());
    }
    let url = format!("{}/api/group/link/join", session.service_url("group")?);
    let payload = json!({ "link": trimmed, "clientLang": session.language });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Transfers group ownership (`changeGroupOwner`) to another group member.
pub fn transfer_group_owner(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    new_owner_id: &str,
) -> Result<(), String> {
    let gid = group_id.trim();
    let uid = new_owner_id.trim();
    if gid.is_empty() || uid.is_empty() {
        return Err("Thiếu mã nhóm hoặc thành viên nhận quyền trưởng nhóm.".to_string());
    }
    let url = format!("{}/api/group/change-owner", session.service_url("group")?);
    let payload = json!({
        "grid": gid,
        "newAdminId": uid,
        "imei": session.imei,
        "language": session.language,
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Uploads and sets a new group avatar (`<= 10 MB`).
pub fn update_group_avatar(
    agent: &ureq::Agent,
    session: &ZaloSession,
    group_id: &str,
    raw_file_name: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("Thiếu mã nhóm.".to_string());
    }
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return Err("Ảnh nhóm phải từ 1 byte đến 10 MB.".to_string());
    }
    if image::guess_format(bytes).is_err() {
        return Err("Tệp đã chọn không phải định dạng ảnh hợp lệ.".to_string());
    }
    let file_name = sanitize_file_name(raw_file_name);
    let params = json!({
        "grid": gid,
        "avatarSize": 120,
        "clientId": format!("gavt_{}", chrono::Utc::now().timestamp_millis()),
        "imei": session.imei,
    });
    let enc = encode_api_aes(&session.secret_key, &params.to_string())?;
    let ep = format!("{}/api/group/avatar", session.service_url("group")?);
    let full_url = session.make_url(&ep, &[("params", &enc)], true)?;
    let boundary = format!("----ZaloLiteGrpAvt{}", chrono::Utc::now().timestamp_millis());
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
        .map_err(|e| format!("Cập nhật ảnh nhóm thất bại: {e}"))?;
    let body = resp.into_string().map_err(|e| format!("Đọc phản hồi ảnh nhóm lỗi: {e}"))?;
    let _ = resolve_zalo_envelope(session, &body)?;
    Ok(())
}
