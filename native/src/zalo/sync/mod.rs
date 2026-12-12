//! High-level Zalo `syncMessages` coordinator implementing Phương án A1:
//! pulls conversations via `cmd 590`, streams message batches in slices of 30 conversations,
//! resolves `noisedId -> realId` in chunks of 50 via `/api/gid/decrypt`, and commits each batch
//! directly into `%LOCALAPPDATA%\ZaloLite\chat.db` with strict `< 200 MB` RAM discipline.
pub mod decompress;
pub mod proto;
pub mod session;
pub mod zproto;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::models::QuoteInfo;
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::ZaloSession;
use crate::zalo::store::{ChatStore, IncomingMessage};
use crate::zalo::ws::WsCommandHub;

use self::proto::{
    decode_conversation_chunk, decode_message_chunk, SyncProtoConversation, SyncProtoMessage,
    SyncProtoPartition,
};
use self::session::{run_sync_session, SyncDeviceStatus, SyncQuery, SyncSessionSettings};
use self::zproto::ZProtoWasm;

const UNLIMITED: i32 = 2_147_483_647;
/// Zalo Web allows up to 30 conversations per `cmd 590` message request; use 15 for smaller,
/// faster batches that avoid mobile upload timeouts or socket resets.
const MAX_QUERIES_PER_REQUEST: usize = 15;
/// `/api/gid/decrypt` decrypts at most 50 noised IDs per HTTP call.
const GID_DECRYPT_CHUNK: usize = 50;
const MENTION_ALL_UID: &str = "-1";
const MAX_SAFE_JS_INT: i64 = 9_007_199_254_740_991;

/// Progress milestones emitted to the UI while `sync_recent_messages_v2` runs.
#[derive(Debug, Clone)]
pub enum SyncProgressEvent {
    LoadingCrypto,
    WaitingPhoneConfirm,
    PhoneWakingUp,
    PhoneConfirmed,
    ConversationsFound(usize),
    BatchProgress {
        done_convs: usize,
        total_convs: usize,
        saved_so_far: usize,
    },
}

/// Summary returned after syncing conversations and messages into `chat.db`.
#[derive(Debug, Clone)]
pub struct SyncV2Summary {
    pub conversations: usize,
    pub total_fetched_messages: usize,
    pub saved_new_messages: usize,
    pub batch_errors: usize,
}

/// Computes the inclusive Unix-millisecond start boundary (`days` clamped to `1..=30`, local 00:00).
pub fn default_from_ms(days: i32) -> i64 {
    let safe_days = i64::from(days.clamp(1, 30));
    let local_now = chrono::Local::now();
    let start_date = local_now.date_naive() - chrono::Duration::days(safe_days);
    start_date
        .and_hms_opt(0, 0, 0)
        .and_then(|ndt| ndt.and_local_timezone(chrono::Local).single())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() - safe_days * 86_400_000)
}

/// Runs Zalo Web's standard `syncMessages` protocol starting from `from_ms` with custom `confirm_timeout`.
/// Shared core for both full manual 14-day sync and automatic delta catch-up sync on app startup.
///
/// # Errors
/// Fails cleanly with a descriptive Vietnamese error if WebSocket is offline, WASM fails,
/// Zalo rejects `cmd 590`, phone refuses/times out, or `/api/gid/decrypt` fails.
#[allow(clippy::too_many_arguments)]
pub fn sync_messages_since_ms(
    agent: &ureq::Agent,
    session: &ZaloSession,
    ws_hub: &WsCommandHub,
    store: &Arc<Mutex<ChatStore>>,
    cache_dir: &std::path::Path,
    cancel_flag: &AtomicBool,
    from_ms: i64,
    confirm_timeout: Duration,
    mut on_progress: impl FnMut(SyncProgressEvent),
    mut on_batch_saved: impl FnMut(usize),
) -> Result<SyncV2Summary, String> {
    if !ws_hub.is_ready() {
        return Err("Chưa có kết nối WebSocket Zalo ổn định. Vui lòng thử lại sau vài giây.".to_string());
    }

    session::dispose_stale_sync_if_any(ws_hub);
    on_progress(SyncProgressEvent::LoadingCrypto);
    let zproto = ZProtoWasm::load_or_fetch(agent, cache_dir)?;
    let identity_key = zproto.generate_key_pair()?;

    let batch_timeout = Duration::from_secs(30);
    let mut seq_index: u32 = 0;

    // Step 1: Request list of recently active conversations (Priority = High / 0).
    let conv_query = [SyncQuery {
        partition: String::new(),
        from: from_ms,
        to: MAX_SAFE_JS_INT,
        limit: UNLIMITED,
    }];
    let conv_out = run_sync_session(
        agent,
        ws_hub,
        &zproto,
        &identity_key,
        &SyncSessionSettings {
            sync_type: "conversation",
            priority: 0,
            queries: &conv_query,
            index: seq_index,
            device_name: "Zalo Lite - Windows",
            confirm_timeout,
            batch_timeout,
            cancel_flag,
        },
        |status| {
            if status == SyncDeviceStatus::WaitingConfirm as i64 {
                on_progress(SyncProgressEvent::WaitingPhoneConfirm);
            } else if status == SyncDeviceStatus::Idle as i64 {
                on_progress(SyncProgressEvent::PhoneWakingUp);
            } else if status == SyncDeviceStatus::Confirmed as i64
                || status == SyncDeviceStatus::BypassConfirmed as i64
            {
                on_progress(SyncProgressEvent::PhoneConfirmed);
            }
        },
    )?;
    seq_index = seq_index.wrapping_add(1);

    let mut conv_by_partition: BTreeMap<String, SyncProtoConversation> = BTreeMap::new();
    for chunk_bytes in &conv_out.chunks {
        let decoded = decode_conversation_chunk(chunk_bytes)?;
        for conv in decoded.conversations {
            conv_by_partition.insert(conv.partition_key(), conv);
        }
    }

    let mut ordered_convs: Vec<(String, SyncProtoConversation)> =
        conv_by_partition.into_iter().collect();
    ordered_convs.sort_by(|a, b| b.1.last_ts.cmp(&a.1.last_ts));

    let total_convs = ordered_convs.len();
    on_progress(SyncProgressEvent::ConversationsFound(total_convs));

    let mut id_cache: HashMap<String, String> = HashMap::new();
    let mut total_fetched = 0usize;
    let mut total_saved = 0usize;
    let mut total_errors = conv_out.errors.len();

    if ordered_convs.is_empty() {
        return Ok(SyncV2Summary {
            conversations: 0,
            total_fetched_messages: 0,
            saved_new_messages: 0,
            batch_errors: total_errors,
        });
    }

    // Lookup map from partition -> SyncProtoConversation for thread_type/last_ts lookup per batch.
    let conv_lookup: HashMap<String, SyncProtoConversation> = ordered_convs
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    // Step 2: Stream message batches in chunks of <= 30 conversations & commit to SQLite per chunk.
    for (chunk_idx, conv_slice) in ordered_convs.chunks(MAX_QUERIES_PER_REQUEST).enumerate() {
        let queries: Vec<SyncQuery> = conv_slice
            .iter()
            .map(|(partition, conv)| SyncQuery {
                partition: partition.clone(),
                from: from_ms,
                to: conv.last_ts.max(from_ms),
                limit: UNLIMITED,
            })
            .collect();

        let msg_out = run_sync_session(
            agent,
            ws_hub,
            &zproto,
            &identity_key,
            &SyncSessionSettings {
                sync_type: "message",
                priority: 2,
                queries: &queries,
                index: seq_index,
                device_name: "Zalo Lite - Windows",
                confirm_timeout,
                batch_timeout,
                cancel_flag,
            },
            |_| {},
        )?;
        seq_index = seq_index.wrapping_add(1);
        total_errors += msg_out.errors.len();

        let mut batch_partitions: Vec<SyncProtoPartition> = Vec::new();
        for chunk_bytes in &msg_out.chunks {
            let decoded = decode_message_chunk(chunk_bytes)?;
            batch_partitions.extend(decoded.partitions);
        }

        // Collect all unresolved noised IDs appearing in this batch + its conversations.
        resolve_missing_ids_for_batch(
            agent,
            session,
            conv_slice,
            &batch_partitions,
            &mut id_cache,
        )?;

        let conv_touches: Vec<(i32, String, i64)> = conv_slice
            .iter()
            .filter_map(|(_, c)| {
                let real_id = id_cache.get(&c.conv_id)?.trim().to_string();
                if real_id.is_empty() {
                    return None;
                }
                Some((c.thread_type(), real_id, c.last_ts))
            })
            .collect();

        let mut normalized_msgs: Vec<IncomingMessage> = Vec::new();
        let mut seen_msg_keys: HashSet<(i32, String, String)> = HashSet::new();

        for part in &batch_partitions {
            let Some(conv) = conv_lookup.get(&part.id) else {
                continue;
            };
            let Some(real_thread_id) = id_cache.get(&conv.conv_id).filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let thread_type = conv.thread_type();
            for m in &part.messages {
                let inc = normalize_proto_message(
                    thread_type,
                    real_thread_id,
                    conv.last_ts,
                    m,
                    &session.uid,
                    &id_cache,
                );
                let dedupe_key = (inc.thread_type, inc.thread_id.clone(), inc.msg_id.clone());
                if seen_msg_keys.insert(dedupe_key) {
                    normalized_msgs.push(inc);
                }
            }
        }

        total_fetched += normalized_msgs.len();
        let saved_now = store
            .lock()
            .map_err(|_| "DB lock poisoned trong sync_messages".to_string())?
            .save_synced_batch(&session.uid, &conv_touches, &normalized_msgs)?;
        total_saved += saved_now;

        if saved_now > 0 {
            on_batch_saved(saved_now);
        }
        let done_convs = ((chunk_idx + 1) * MAX_QUERIES_PER_REQUEST).min(total_convs);
        on_progress(SyncProgressEvent::BatchProgress {
            done_convs,
            total_convs,
            saved_so_far: total_saved,
        });
    }

    Ok(SyncV2Summary {
        conversations: total_convs,
        total_fetched_messages: total_fetched,
        saved_new_messages: total_saved,
        batch_errors: total_errors,
    })
}

fn resolve_missing_ids_for_batch(
    agent: &ureq::Agent,
    session: &ZaloSession,
    conv_slice: &[(String, SyncProtoConversation)],
    partitions: &[SyncProtoPartition],
    id_cache: &mut HashMap<String, String>,
) -> Result<(), String> {
    let mut needed: Vec<String> = Vec::new();
    let mut queued: HashSet<String> = HashSet::new();

    let mut queue_id = |id: &str| {
        if !id.is_empty() && id != MENTION_ALL_UID && !id_cache.contains_key(id) && queued.insert(id.to_string()) {
            needed.push(id.to_string());
        }
    };

    for (_, c) in conv_slice {
        queue_id(&c.conv_id);
    }
    for p in partitions {
        for m in &p.messages {
            queue_id(&m.sender_id);
            if let Some(meta) = &m.meta {
                if let Some(q) = &meta.quote {
                    queue_id(&q.owner_id);
                }
                for men in &meta.mentions {
                    queue_id(&men.uid);
                }
            }
        }
    }

    if needed.is_empty() {
        return Ok(());
    }

    let profile_base = session.service_url("profile")?;
    let endpoint = format!("{profile_base}/api/gid/decrypt");

    for chunk in needed.chunks(GID_DECRYPT_CHUNK) {
        let global_uids_json =
            serde_json::to_string(chunk).map_err(|e| format!("Serialize globalUids lỗi: {e}"))?;
        let payload = json!({ "globalUids": global_uids_json });
        let data = call_zalo_api(agent, session, "GET", &endpoint, &[], Some(&payload))?;
        let gid_map = data
            .get("data")
            .and_then(|v| v.as_object())
            .or_else(|| data.as_object());
        if let Some(obj) = gid_map {
            for (noised, real_val) in obj {
                if let Some(real_str) = real_val.as_str().filter(|s| !s.is_empty()) {
                    id_cache.insert(noised.clone(), real_str.to_string());
                } else if let Some(n) = real_val.as_i64() {
                    id_cache.insert(noised.clone(), n.to_string());
                }
            }
        }
        // Only treat an ID as resolved if `/api/gid/decrypt` actually returned a mapping;
        // never write raw noised IDs (e.g. `Q7NHNQ...`) into `chat.db` as fake conversations!
    }
    Ok(())
}

/// Converts a protobuf `SyncProtoMessage` into `IncomingMessage` matching `ChatStore` & `ws.rs`.
pub fn normalize_proto_message(
    thread_type: i32,
    real_thread_id: &str,
    conv_last_ts: i64,
    msg: &SyncProtoMessage,
    own_uid: &str,
    id_cache: &HashMap<String, String>,
) -> IncomingMessage {
    let raw_id = if !msg.global_id.is_empty() && msg.global_id != "0" {
        msg.global_id.clone()
    } else if !msg.client_id.is_empty() && msg.client_id != "0" {
        msg.client_id.clone()
    } else {
        format!("sync_{}_{}", msg.timestamp, msg.sender_id)
    };

    let resolved_sender = id_cache
        .get(&msg.sender_id)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| msg.sender_id.clone());
    let is_self = !own_uid.is_empty() && resolved_sender == own_uid;

    let attach = msg.meta.as_ref().and_then(|meta| meta.attachs.first());
    let mut kind = "text".to_string();
    let mut text = msg.content.clone();
    let mut url = String::new();
    let mut thumb = String::new();
    let mut file_name = String::new();

    if let Some(a) = attach {
        let a_type = a.attach_type.to_ascii_lowercase();
        url = a.href.clone();
        thumb = a.thumb.clone();
        file_name = a.title.clone();

        if a_type.contains("sticker") {
            kind = "sticker".to_string();
        } else if a_type.contains("video") {
            kind = "video".to_string();
        } else if a_type.contains("voice") {
            kind = "voice".to_string();
        } else if a_type.contains("photo") || a_type.contains("img") || a_type.contains("gif") || !thumb.is_empty() {
            kind = "image".to_string();
        } else if a_type.contains("file") || (!file_name.is_empty() && !url.is_empty()) {
            kind = "file".to_string();
        } else if a_type.contains("recommended") {
            kind = "link".to_string();
        }

        if text.is_empty() {
            if !a.description.is_empty() {
                text = a.description.clone();
            } else if !a.title.is_empty() {
                text = a.title.clone();
            }
        }
    }

    let quote = msg.meta.as_ref().and_then(|meta| meta.quote.as_ref()).map(|q| {
        let owner_id = id_cache
            .get(&q.owner_id)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| q.owner_id.clone());
        let q_msg_id = if !q.global_msg_id.is_empty() && q.global_msg_id != "0" {
            q.global_msg_id.clone()
        } else {
            q.cli_msg_id.clone()
        };
        let q_text = if q.msg.is_empty() {
            "[Tin nhắn]".to_string()
        } else {
            q.msg.clone()
        };
        QuoteInfo {
            msg_id: q_msg_id,
            sender_id: owner_id,
            sender_name: q.from_d.clone(),
            text: q_text,
        }
    });

    let ts = if msg.timestamp > 0 {
        msg.timestamp
    } else if conv_last_ts > 0 {
        conv_last_ts
    } else {
        chrono::Utc::now().timestamp_millis()
    };

    let ttl = msg.meta.as_ref().map(|m| m.ttl).unwrap_or(0);
    let raw_json = if let Some(Value::Object(_)) = attach.and_then(|a| serde_json::from_str::<Value>(&a.params).ok()) {
        attach.map(|a| a.params.clone()).unwrap_or_else(|| "{}".to_string())
    } else {
        "{}".to_string()
    };

    IncomingMessage {
        thread_type,
        thread_id: real_thread_id.to_string(),
        msg_id: raw_id,
        cli_msg_id: msg.client_id.clone(),
        sender_id: resolved_sender,
        sender_name: String::new(),
        ts,
        is_self,
        kind,
        text,
        url,
        thumb,
        file_name,
        deleted: false,
        quote,
        msg_type: msg.msg_type.to_string(),
        ttl,
        raw_json,
    }
}
