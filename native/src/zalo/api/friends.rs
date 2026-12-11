//! Friends & Friend Request Zalo APIs (`getAllFriends`, `sendFriendRequest`,
//! `getSentFriendRequest`, `accept/reject`, `removeFriend`, `block/unblock`,
//! `changeFriendAlias`, `getFriendOnlines`, `getFriendRecommendations`).
use serde_json::{json, Value};

use crate::models::{FriendRecommItem, OnlineFriend, SentFriendRequest};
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
                .unwrap_or(&uid)
                .to_string();
            let avatar = f
                .get("avatar")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.push(ConversationSeed {
                thread_type: 0,
                thread_id: uid,
                name,
                avatar_url: avatar,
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
            out.push(SentFriendRequest {
                user_id: uid.clone(),
                display_name: name,
                message: msg,
                time,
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
