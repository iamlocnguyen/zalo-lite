//! Friends & Friend Request Zalo APIs (`getAllFriends`, `sendFriendRequest`,
//! `getSentFriendRequest`, `accept/reject`, `removeFriend`, `block/unblock`,
//! `changeFriendAlias`, `getFriendOnlines`, `getFriendRecommendations`).
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::models::{
    BlockedUserItem, FriendRecommItem, OnlineFriend, SentFriendRequest, UserProfileDetail,
};
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::store::ConversationSeed;

/// Fetches the user's entire friend list (`getAllFriends`).
pub fn fetch_all_friends(agent: &ureq::Agent, session: &ZaloSession) -> Result<Vec<ConversationSeed>, String> {
    let base = format!("{}/api/social/friend/getfriends", session.service_url("profile")?);
    let payload = json!({
        "incInvalid": 1,
        "page": 1,
        "count": 20000,
        "avatar_size": 120,
        "actiontime": 0,
        "imei": session.imei,
    });
    let data = call_zalo_api(agent, session, "GET", &base, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(arr) = data.as_array() {
        for f in arr {
            let uid = value_to_string(f.get("userId")).unwrap_or_default();
            if uid.is_empty() {
                continue;
            }
            let name = f
                .get("displayName")
                .or_else(|| f.get("zaloName"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != uid)
                .unwrap_or("")
                .to_string();
            let avatar = f
                .get("avatar")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let is_oa = uid == "418510880572375244"
                || f.get("type").and_then(|v| v.as_i64()) == Some(1)
                || f.get("oaInfo").is_some_and(|v| !v.is_null())
                || f.get("oaName").and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty());
            out.push(ConversationSeed {
                thread_type: 0,
                thread_id: uid,
                name,
                avatar_url: avatar,
                is_oa,
            });
        }
    }
    Ok(out)
}

/// Sends a friend request to `user_id`.
pub fn send_friend_request(
    agent: &ureq::Agent,
    session: &ZaloSession,
    user_id: &str,
    message: &str,
) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let url = format!("{}/api/friend/sendreq", session.service_url("friend")?);
    let payload = json!({
        "toid": user_id.trim(),
        "msg": if message.trim().is_empty() { "Xin chào, kết bạn với mình nhé!" } else { message.trim() },
        "reqsrc": 30,
        "imei": session.imei,
        "language": session.language,
        "srcParams": "{\"uidTo\":\"\"}",
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Fetches outgoing friend requests (`getSentFriendRequest`).
pub fn get_sent_friend_requests(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<SentFriendRequest>, String> {
    let url = format!("{}/api/friend/requested/list", session.service_url("friend")?);
    let payload = json!({
        "language": session.language,
        "imei": session.imei,
    });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(obj) = data.as_object() {
        for (uid, item) in obj {
            let name = item
                .get("displayName")
                .or_else(|| item.get("zaloName"))
                .and_then(|v| v.as_str())
                .unwrap_or(uid)
                .to_string();
            let msg = item
                .pointer("/fReqInfo/message")
                .or_else(|| item.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let time = item
                .pointer("/fReqInfo/time")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let avatar = item
                .get("avatar")
                .or_else(|| item.get("avt"))
                .or_else(|| item.get("fullAvt"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.push(SentFriendRequest {
                user_id: uid.clone(),
                display_name: name,
                message: msg,
                time,
                avatar,
            });
        }
    }
    Ok(out)
}

/// Accepts an incoming friend request (`acceptFriendRequest`).
pub fn accept_friend_request(agent: &ureq::Agent, session: &ZaloSession, user_id: &str) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let url = format!("{}/api/friend/accept", session.service_url("friend")?);
    let payload = json!({ "fid": user_id.trim(), "language": session.language });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Rejects an incoming friend request (`rejectFriendRequest`).
pub fn reject_friend_request(agent: &ureq::Agent, session: &ZaloSession, user_id: &str) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let url = format!("{}/api/friend/reject", session.service_url("friend")?);
    let payload = json!({ "fid": user_id.trim(), "language": session.language });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Cancels/undoes an outgoing friend request (`undoFriendRequest`).
pub fn undo_friend_request(agent: &ureq::Agent, session: &ZaloSession, user_id: &str) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let url = format!("{}/api/friend/requested/undo", session.service_url("friend")?);
    let payload = json!({ "fid": user_id.trim(), "imei": session.imei });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Unfriends a user (`removeFriend`).
pub fn remove_friend(agent: &ureq::Agent, session: &ZaloSession, user_id: &str) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let url = format!("{}/api/friend/remove", session.service_url("friend")?);
    let payload = json!({ "fid": user_id.trim(), "imei": session.imei });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Blocks or unblocks a user (`blockUser` / `unblockUser`).
pub fn set_block_user(
    agent: &ureq::Agent,
    session: &ZaloSession,
    user_id: &str,
    blocked: bool,
) -> Result<(), String> {
    if user_id.trim().is_empty() {
        return Err("Thiếu userId".to_string());
    }
    let ep = if blocked { "block" } else { "unblock" };
    let url = format!("{}/api/friend/{ep}", session.service_url("friend")?);
    let payload = json!({ "fid": user_id.trim(), "imei": session.imei });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Lists users blocked by the signed-in account (`/api/friend/blocklistv2`).
///
/// Paginates up to 10 pages (`count = 50`) and returns normalized [`BlockedUserItem`] rows.
pub fn get_blocked_users(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<BlockedUserItem>, String> {
    let url = format!("{}/api/friend/blocklistv2", session.service_url("friend")?);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for page in 1..=10 {
        let payload = json!({ "page": page, "count": 50, "avatar": 75 });
        let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
        if let Some(arr) = data.get("profiles").and_then(|v| v.as_array()) {
            for item in arr {
                let uid = value_to_string(item.get("userId").or_else(|| item.get("uid")))
                    .unwrap_or_default();
                if uid.is_empty() || !seen.insert(uid.clone()) {
                    continue;
                }
                let display_name = item
                    .get("displayName")
                    .or_else(|| item.get("zaloName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&uid)
                    .to_string();
                let avatar_url = item
                    .get("avatar")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                out.push(BlockedUserItem {
                    user_id: uid,
                    display_name,
                    avatar_url,
                });
            }
        }
        let has_more = data
            .get("has_more")
            .or_else(|| data.get("hasMore"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_more {
            break;
        }
    }
    Ok(out)
}

/// Sets a custom alias for a friend (`changeFriendAlias`).
pub fn change_friend_alias(
    agent: &ureq::Agent,
    session: &ZaloSession,
    user_id: &str,
    alias: &str,
) -> Result<(), String> {
    if user_id.trim().is_empty() || alias.trim().is_empty() {
        return Err("Thiếu userId hoặc tên gợi nhớ".to_string());
    }
    let url = format!("{}/api/alias/update", session.service_url("alias")?);
    let payload = json!({
        "friendId": user_id.trim(),
        "alias": alias.trim(),
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    Ok(())
}

/// Checks currently online friends on demand (`getFriendOnlines`).
pub fn get_online_friends(agent: &ureq::Agent, session: &ZaloSession) -> Result<Vec<OnlineFriend>, String> {
    let url = format!("{}/api/social/friend/onlines", session.service_url("profile")?);
    let payload = json!({ "imei": session.imei });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut out = Vec::new();
    if let Some(arr) = data.get("onlines").and_then(|v| v.as_array()) {
        for item in arr {
            let uid = value_to_string(item.get("userId")).unwrap_or_default();
            if uid.is_empty() {
                continue;
            }
            let status = item
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("online")
                .to_string();
            out.push(OnlineFriend { user_id: uid, status });
        }
    }
    Ok(out)
}

/// Fetches incoming friend requests (`recommType == 2`) and friend suggestions (`recommType == 1`).
pub fn get_friend_recommendations(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<(Vec<FriendRecommItem>, Vec<FriendRecommItem>), String> {
    let url = format!("{}/api/friend/recommendsv2/list", session.service_url("friend")?);
    let payload = json!({ "imei": session.imei });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let mut incoming = Vec::new();
    let mut suggestions = Vec::new();
    if let Some(arr) = data.get("recommItems").and_then(|v| v.as_array()) {
        for item in arr {
            let rtype = item.get("recommType").and_then(|v| v.as_i64()).unwrap_or(0);
            let info = item.get("dataInfo").unwrap_or(&Value::Null);
            let uid = value_to_string(info.get("userId")).unwrap_or_default();
            if uid.is_empty() {
                continue;
            }
            let entry = FriendRecommItem {
                user_id: uid.clone(),
                display_name: info
                    .get("displayName")
                    .or_else(|| info.get("zaloName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&uid)
                    .to_string(),
                message: info
                    .get("recommInfo")
                    .and_then(|r| r.get("message"))
                    .or_else(|| info.get("status"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                time: info.get("recommTime").and_then(|v| v.as_i64()).unwrap_or(0),
                avatar: info
                    .get("avatar")
                    .or_else(|| info.get("avt"))
                    .or_else(|| info.get("fullAvt"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            };
            if rtype == 2 {
                incoming.push(entry);
            } else {
                suggestions.push(entry);
            }
        }
    }
    Ok((incoming, suggestions))
}

/// Resolves display names and avatars in batches of 50 via `/api/social/friend/getprofiles/v2`
/// for any list of 1-on-1 user IDs (friends, non-friends/strangers, and supported accounts).
pub fn fetch_profiles_by_ids(
    agent: &ureq::Agent,
    session: &ZaloSession,
    user_ids: &[String],
) -> Result<Vec<ConversationSeed>, String> {
    let mut unique_ids = Vec::new();
    let mut seen = HashSet::new();
    for raw in user_ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed != "0" && seen.insert(trimmed.to_string()) {
            unique_ids.push(trimmed.to_string());
        }
    }
    if unique_ids.is_empty() {
        return Ok(Vec::new());
    }

    let profile_url = format!(
        "{}/api/social/friend/getprofiles/v2",
        session.service_url("profile")?
    );
    let mut out = Vec::new();
    let mut last_err: Option<String> = None;
    let mut any_ok = false;

    for chunk in unique_ids.chunks(50) {
        let formatted: Vec<String> = chunk
            .iter()
            .map(|id| {
                if id.contains('_') {
                    id.clone()
                } else {
                    format!("{id}_0")
                }
            })
            .collect();
        let payload = json!({
            "phonebook_version": 0,
            "friend_pversion_map": formatted,
            "avatar_size": 120,
            "language": session.language,
            "show_online_status": 0,
            "imei": session.imei,
        });
        match call_zalo_api(agent, session, "POST", &profile_url, &[], Some(&payload)) {
            Ok(prof_data) => {
                any_ok = true;
                for map_key in ["changed_profiles", "unchanged_profiles"] {
                    if let Some(map) = prof_data.get(map_key).and_then(|v| v.as_object()) {
                        for (uid_key, prof) in map {
                            let uid = uid_key.split('_').next().unwrap_or(uid_key).trim().to_string();
                            if uid.is_empty() || uid == "0" {
                                continue;
                            }
                            let name = prof
                                .get("displayName")
                                .or_else(|| prof.get("zaloName"))
                                .or_else(|| prof.get("oaName"))
                                .or_else(|| prof.get("name"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty() && *s != uid)
                                .unwrap_or("")
                                .to_string();
                            let avatar = prof
                                .get("avatar")
                                .or_else(|| prof.get("avt"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let is_oa = uid == "418510880572375244"
                                || prof.get("type").and_then(|v| v.as_i64()) == Some(1)
                                || prof.get("oaInfo").is_some_and(|v| !v.is_null())
                                || prof
                                    .get("oaName")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(|s| !s.trim().is_empty());
                            if !name.is_empty() || !avatar.is_empty() || is_oa {
                                out.push(ConversationSeed {
                                    thread_type: 0,
                                    thread_id: uid,
                                    name,
                                    avatar_url: avatar,
                                    is_oa,
                                });
                            }
                        }
                    }
                }
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }

    if !any_ok {
        if let Some(err) = last_err {
            return Err(err);
        }
    }
    Ok(out)
}

/// Fetches detailed user profile fields (`/api/social/friend/getprofiles/v2`) for the Profile Inspector modal.
pub fn fetch_peer_profile_detail(
    agent: &ureq::Agent,
    session: &ZaloSession,
    user_id: &str,
) -> Result<UserProfileDetail, String> {
    let uid = user_id.trim();
    if uid.is_empty() || uid == "0" {
        return Err("Thiếu mã người dùng.".to_string());
    }
    let profile_url = format!(
        "{}/api/social/friend/getprofiles/v2",
        session.service_url("profile")?
    );
    let formatted = if uid.contains('_') {
        uid.to_string()
    } else {
        format!("{uid}_0")
    };
    let payload = json!({
        "phonebook_version": 0,
        "friend_pversion_map": [formatted],
        "avatar_size": 240,
        "language": session.language,
        "show_online_status": 1,
        "imei": session.imei,
    });
    let prof_data = call_zalo_api(agent, session, "POST", &profile_url, &[], Some(&payload))?;
    let mut found_prof: Option<&Value> = None;
    for map_key in ["changed_profiles", "unchanged_profiles"] {
        if let Some(map) = prof_data.get(map_key).and_then(|v| v.as_object()) {
            for (k, v) in map {
                let base_k = k.split('_').next().unwrap_or(k).trim();
                if base_k == uid {
                    found_prof = Some(v);
                    break;
                }
            }
            if found_prof.is_some() {
                break;
            }
        }
    }
    let Some(prof) = found_prof else {
        return Err("Không tìm thấy thông tin hồ sơ người dùng.".to_string());
    };
    let display_name = prof
        .get("displayName")
        .or_else(|| prof.get("oaName"))
        .or_else(|| prof.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let zalo_name = prof
        .get("zaloName")
        .and_then(|v| v.as_str())
        .unwrap_or(&display_name)
        .trim()
        .to_string();
    let avatar = prof
        .get("avatar")
        .or_else(|| prof.get("avt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let cover = prof
        .get("cover")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let bio = prof
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let phone = prof
        .get("phoneNumber")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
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
        .trim()
        .to_string();
    let is_oa = uid == "418510880572375244"
        || prof.get("type").and_then(|v| v.as_i64()) == Some(1)
        || prof.get("oaInfo").is_some_and(|v| !v.is_null());

    Ok(UserProfileDetail {
        user_id: uid.to_string(),
        display_name: if display_name.is_empty() {
            zalo_name.clone()
        } else {
            display_name
        },
        zalo_name,
        alias: String::new(),
        avatar,
        cover,
        bio,
        phone,
        gender,
        dob,
        is_friend: None,
        is_blocked: false,
        is_oa,
        online_status: String::new(),
        mutual_groups: Vec::new(),
    })
}
