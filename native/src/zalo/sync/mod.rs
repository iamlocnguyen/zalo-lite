//! High-level Zalo `syncMessages` coordinator implementing Phương án A1:
//! pulls conversations via `cmd 590`, streams message batches in slices of 30 conversations,
//! resolves `noisedId -> realId` in chunks of 50 via `/api/gid/decrypt`, and commits each batch
//! directly into `%LOCALAPPDATA%\ZaloLite\chat.db` with strict `< 200 MB` RAM discipline.
pub mod decompress;
pub mod proto;
pub mod session;
pub mod zproto;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::models::{AttachmentItem, QuoteInfo};
use crate::zalo::api::call_zalo_api;
use crate::zalo::auth::ZaloSession;
use crate::zalo::store::{ChatStore, IncomingMessage};
use crate::zalo::ws::WsCommandHub;

use self::proto::{
    decode_conversation_chunk, decode_message_chunk, SyncProtoAttach, SyncProtoConversation,
    SyncProtoMessage, SyncProtoPartition,
};
use self::session::{run_sync_session, ws_log_sync_err, SyncDeviceStatus, SyncQuery, SyncSessionSettings};
use self::zproto::{KeyPairBytes, ZProtoWasm};

const UNLIMITED: i32 = 2_147_483_647;
/// Zalo Web allows up to 30 conversations per `cmd 590` message request; use 15 for fast
/// delta syncs and 5 for `from_ms == 0` full-history syncs to avoid mobile timeouts/resets.
const DEFAULT_QUERIES_PER_REQUEST: usize = 15;
const FULL_HISTORY_QUERIES_PER_REQUEST: usize = 8;
const DEFAULT_BATCH_TIMEOUT_SECS: u64 = 30;
const FULL_HISTORY_BATCH_TIMEOUT_SECS: u64 = 60;
const MESSAGE_BATCH_CONFIRM_CAP_SECS: u64 = 35;
/// Earliest practical Zalo Unix timestamp (2012-01-01T00:00:00Z) used only as lower bisection bound when `from_ms == 0`.
const FULL_HISTORY_FALLBACK_START_MS: i64 = 1_325_376_000_000;
const MAX_BISECT_DEPTH: usize = 4;
const WS_RECONNECT_WAIT_MAX: Duration = Duration::from_secs(25);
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

/// Computes the inclusive Unix-millisecond start boundary (`<= 0` returns `0` for full A-Z history;
/// positive values clamp to `1..=365` days from local midnight `00:00`).
pub fn default_from_ms(days: i32) -> i64 {
    if days <= 0 {
        return 0;
    }
    let safe_days = i64::from(days.clamp(1, 365));
    let local_now = chrono::Local::now();
    let start_date = local_now.date_naive() - chrono::Duration::days(safe_days);
    start_date
        .and_hms_opt(0, 0, 0)
        .and_then(|ndt| ndt.and_local_timezone(chrono::Local).single())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() - safe_days * 86_400_000)
}

/// Polls until WebSocket reconnects or `max_wait` expires so a brief mobile/socket reset
/// does not abort a full A-Z sync partway through.
fn wait_ws_ready(
    ws_hub: &WsCommandHub,
    cancel_flag: &AtomicBool,
    max_wait: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + max_wait;
    while !ws_hub.is_ready() {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err("Đã hủy đồng bộ theo yêu cầu.".to_string());
        }
        if Instant::now() >= deadline {
            return Err(
                "Chưa có kết nối WebSocket Zalo ổn định. Vui lòng thử lại sau vài giây."
                    .to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

fn is_transient_ws_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("websocket")
        || err.contains("Kênh sự kiện")
        || err.contains("ngắt")
        || err.contains("mất kết nối")
        || lower.contains("connection reset")
}

fn is_phone_unavailable_error(err: &str) -> bool {
    err.contains("ở chế độ nền")
        || err.contains("không phản hồi")
        || err.contains("từ chối")
}

fn is_split_eligible_error(err: &str) -> bool {
    if is_phone_unavailable_error(err) {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    is_transient_ws_error(err)
        || lower.contains("timeout")
        || err.contains("Quá thời gian")
        || err.contains("quá thời gian")
        || err.contains("quá lớn")
}

struct BatchQueryOutcome {
    partitions: Vec<SyncProtoPartition>,
    errors: usize,
    phone_unavailable: bool,
}

/// Executes a message-sync query batch with WS reconnect retries, 1-conversation fallback split,
/// and time-window bisection (`bisect_depth < MAX_BISECT_DEPTH`) to avoid dropping messages on
/// large histories or mobile socket resets.
#[allow(clippy::too_many_arguments)]
fn run_message_queries_with_recovery(
    agent: &ureq::Agent,
    ws_hub: &WsCommandHub,
    zproto: &ZProtoWasm,
    identity_key: &KeyPairBytes,
    queries: &[SyncQuery],
    seq_index: &mut u32,
    confirm_timeout: Duration,
    batch_timeout: Duration,
    cancel_flag: &AtomicBool,
    bisect_depth: usize,
) -> Result<BatchQueryOutcome, String> {
    if queries.is_empty() {
        return Ok(BatchQueryOutcome {
            partitions: Vec::new(),
            errors: 0,
            phone_unavailable: false,
        });
    }

    let mut attempt = 0u8;
    let max_ws_retries = 2u8;
    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err("Đã hủy đồng bộ theo yêu cầu.".to_string());
        }
        wait_ws_ready(ws_hub, cancel_flag, WS_RECONNECT_WAIT_MAX)?;
        let current_seq = *seq_index;
        *seq_index = seq_index.wrapping_add(1);

        match run_sync_session(
            agent,
            ws_hub,
            zproto,
            identity_key,
            &SyncSessionSettings {
                sync_type: "message",
                priority: 2,
                queries,
                index: current_seq,
                device_name: "Zalo Lite - Windows",
                confirm_timeout,
                batch_timeout,
                cancel_flag,
            },
            |_| {},
        ) {
            Ok(msg_out) => {
                let mut parts = Vec::new();
                for chunk_bytes in &msg_out.chunks {
                    let decoded = decode_message_chunk(chunk_bytes)?;
                    parts.extend(decoded.partitions);
                }
                return Ok(BatchQueryOutcome {
                    partitions: parts,
                    errors: msg_out.errors.len(),
                    phone_unavailable: false,
                });
            }
            Err(err) => {
                if cancel_flag.load(Ordering::Relaxed) {
                    return Err(err);
                }
                // Wait for WS auto-reconnect and retry the same slice before splitting; fail fast if still offline.
                if is_transient_ws_error(&err) && attempt < max_ws_retries {
                    attempt += 1;
                    ws_log_sync_err(&format!(
                        "[sync] transient WS error at depth={bisect_depth}, retry {attempt}/{max_ws_retries}: {err}"
                    ));
                    std::thread::sleep(Duration::from_millis(800 * u64::from(attempt)));
                    wait_ws_ready(ws_hub, cancel_flag, WS_RECONNECT_WAIT_MAX)?;
                    session::dispose_stale_sync_if_any(ws_hub);
                    continue;
                }

                // Multi-conversation failure: isolate bad conversations by retrying one per call.
                if queries.len() > 1 && is_split_eligible_error(&err) {
                    ws_log_sync_err(&format!(
                        "[sync] splitting failed batch of {} conversations into singletons: {err}",
                        queries.len()
                    ));
                    let mut all_parts = Vec::new();
                    let mut all_errs = 0usize;
                    let mut any_phone_idle = false;
                    for single in queries {
                        let out = run_message_queries_with_recovery(
                            agent,
                            ws_hub,
                            zproto,
                            identity_key,
                            std::slice::from_ref(single),
                            seq_index,
                            confirm_timeout,
                            batch_timeout,
                            cancel_flag,
                            bisect_depth,
                        )?;
                        all_parts.extend(out.partitions);
                        all_errs += out.errors;
                        any_phone_idle |= out.phone_unavailable;
                    }
                    return Ok(BatchQueryOutcome {
                        partitions: all_parts,
                        errors: all_errs,
                        phone_unavailable: any_phone_idle,
                    });
                }

                // Single huge conversation failure: bisect `[from, to]` to stay inside mobile upload limits.
                if queries.len() == 1
                    && bisect_depth < MAX_BISECT_DEPTH
                    && is_split_eligible_error(&err)
                {
                    let q = &queries[0];
                    let effective_from = if q.from <= 0 {
                        FULL_HISTORY_FALLBACK_START_MS
                    } else {
                        q.from
                    };
                    if q.to > effective_from + 86_400_000 {
                        let mid = effective_from + (q.to - effective_from) / 2;
                        let older = SyncQuery {
                            partition: q.partition.clone(),
                            from: q.from,
                            to: mid,
                            limit: q.limit,
                        };
                        let newer = SyncQuery {
                            partition: q.partition.clone(),
                            from: mid + 1,
                            to: q.to,
                            limit: q.limit,
                        };
                        ws_log_sync_err(&format!(
                            "[sync] bisecting partition={} depth={} range=[{}..={}] due to: {err}",
                            q.partition, bisect_depth, q.from, q.to
                        ));
                        let mut out_old = run_message_queries_with_recovery(
                            agent,
                            ws_hub,
                            zproto,
                            identity_key,
                            &[older],
                            seq_index,
                            confirm_timeout,
                            batch_timeout,
                            cancel_flag,
                            bisect_depth + 1,
                        )?;
                        let out_new = run_message_queries_with_recovery(
                            agent,
                            ws_hub,
                            zproto,
                            identity_key,
                            &[newer],
                            seq_index,
                            confirm_timeout,
                            batch_timeout,
                            cancel_flag,
                            bisect_depth + 1,
                        )?;
                        out_old.partitions.extend(out_new.partitions);
                        return Ok(BatchQueryOutcome {
                            partitions: out_old.partitions,
                            errors: out_old.errors + out_new.errors,
                            phone_unavailable: out_old.phone_unavailable || out_new.phone_unavailable,
                        });
                    }
                }

                // If WS itself died permanently, fail loudly instead of silently skipping every remaining batch.
                wait_ws_ready(ws_hub, cancel_flag, WS_RECONNECT_WAIT_MAX)?;
                let phone_unavailable = is_phone_unavailable_error(&err);
                ws_log_sync_err(&format!(
                    "[sync] leaf batch failed for partition(s)={}, counting batch_error: {err}",
                    queries.len()
                ));
                return Ok(BatchQueryOutcome {
                    partitions: Vec::new(),
                    errors: queries.len(),
                    phone_unavailable,
                });
            }
        }
    }
}

/// Runs Zalo Web's standard `syncMessages` protocol starting from `from_ms` (`0` = all history A-Z)
/// with custom `confirm_timeout`. Shared core for manual full sync and startup delta catch-up.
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
    wait_ws_ready(ws_hub, cancel_flag, WS_RECONNECT_WAIT_MAX)?;

    session::dispose_stale_sync_if_any(ws_hub);
    on_progress(SyncProgressEvent::LoadingCrypto);
    let zproto = ZProtoWasm::load_or_fetch(agent, cache_dir)?;
    let identity_key = zproto.generate_key_pair()?;

    let full_history = from_ms <= 0;
    let queries_per_request = if full_history {
        FULL_HISTORY_QUERIES_PER_REQUEST
    } else {
        DEFAULT_QUERIES_PER_REQUEST
    };
    let batch_timeout = Duration::from_secs(if full_history {
        FULL_HISTORY_BATCH_TIMEOUT_SECS
    } else {
        DEFAULT_BATCH_TIMEOUT_SECS
    });
    let mut seq_index: u32 = 0;

    // Step 1: Request list of conversations (Priority = High / 0).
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
    ordered_convs.sort_by_key(|a| std::cmp::Reverse(a.1.last_ts));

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

    // Step 2: Stream message batches in small resilient chunks & commit to SQLite per chunk.
    // Conversation step already woke/confirmed phone, so cap per-batch confirm wait at 35s
    // and bail out cleanly if the phone sleeps for 2 consecutive chunks so group/Cloud sync continues.
    let msg_confirm_timeout = confirm_timeout.min(Duration::from_secs(MESSAGE_BATCH_CONFIRM_CAP_SECS));
    let mut consecutive_phone_idle = 0usize;
    for (chunk_idx, conv_slice) in ordered_convs.chunks(queries_per_request).enumerate() {
        let queries: Vec<SyncQuery> = conv_slice
            .iter()
            .map(|(partition, conv)| SyncQuery {
                partition: partition.clone(),
                from: from_ms,
                to: conv.last_ts.max(from_ms),
                limit: UNLIMITED,
            })
            .collect();

        let outcome = run_message_queries_with_recovery(
            agent,
            ws_hub,
            &zproto,
            &identity_key,
            &queries,
            &mut seq_index,
            msg_confirm_timeout,
            batch_timeout,
            cancel_flag,
            0,
        )?;
        let batch_partitions = outcome.partitions;
        total_errors += outcome.errors;

        // Collect all unresolved noised IDs appearing in this batch + its conversations.
        let unresolved_convs = resolve_missing_ids_for_batch(
            agent,
            session,
            conv_slice,
            &batch_partitions,
            &mut id_cache,
        )?;
        total_errors += unresolved_convs;

        let conv_touches: Vec<(i32, String, i64)> = conv_slice
            .iter()
            .filter_map(|(_, c)| {
                let real_id = id_cache.get(&c.conv_id)?.trim().to_string();
                if real_id.is_empty() {
                    return None;
                }
                let tt = c.thread_type();
                let canonical = crate::zalo::auth::canonical_thread_id(
                    tt,
                    &real_id,
                    &session.uid,
                    &session.self_aliases,
                );
                Some((tt, canonical, c.last_ts))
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
            let canonical_thread_id = crate::zalo::auth::canonical_thread_id(
                thread_type,
                real_thread_id,
                &session.uid,
                &session.self_aliases,
            );
            for m in &part.messages {
                let inc = normalize_proto_message_with_aliases(
                    thread_type,
                    &canonical_thread_id,
                    conv.last_ts,
                    m,
                    &session.uid,
                    &session.self_aliases,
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
        let done_convs = ((chunk_idx + 1) * queries_per_request).min(total_convs);
        on_progress(SyncProgressEvent::BatchProgress {
            done_convs,
            total_convs,
            saved_so_far: total_saved,
        });

        let idle_limit = if full_history { 5 } else { 2 };
        if outcome.phone_unavailable {
            consecutive_phone_idle += 1;
            if consecutive_phone_idle >= idle_limit {
                let remaining = total_convs.saturating_sub(done_convs);
                total_errors += remaining;
                ws_log_sync_err(&format!(
                    "[sync] stopping cmd 590 message loop after {consecutive_phone_idle} consecutive phone-idle chunks (remaining={remaining})"
                ));
                break;
            }
            std::thread::sleep(Duration::from_millis(if full_history { 2500 } else { 1500 }));
        } else {
            consecutive_phone_idle = 0;
            if full_history && done_convs < total_convs {
                std::thread::sleep(Duration::from_millis(350));
            }
        }
    }

    Ok(SyncV2Summary {
        conversations: total_convs,
        total_fetched_messages: total_fetched,
        saved_new_messages: total_saved,
        batch_errors: total_errors,
    })
}

/// Encrypts a plain `user_id` or `group_id` into Zalo's noised `globalUid` via `/api/gid/encrypt`.
fn encrypt_single_global_uid(
    agent: &ureq::Agent,
    session: &ZaloSession,
    raw_uid: &str,
) -> Option<String> {
    let profile_base = session.service_url("profile").ok()?;
    let endpoint = format!("{profile_base}/api/gid/encrypt");
    for payload in [
        json!({ "noiseUids": [raw_uid] }),
        json!({ "noiseUids": serde_json::to_string(&[raw_uid]).unwrap_or_default() }),
    ] {
        let Ok(data) = call_zalo_api(agent, session, "GET", &endpoint, &[], Some(&payload)) else {
            continue;
        };
        let obj = data
            .get("data")
            .and_then(|v| v.as_object())
            .or_else(|| data.as_object());
        if let Some(map) = obj {
            if let Some(val) = map.get(raw_uid).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Pulls full `from = 0` `cmd 590` message history for a SINGLE conversation (`1-1` or `group`)
/// directly from the phone without syncing every other thread, matching Zalo PC's on-demand sync.
#[allow(clippy::too_many_arguments)]
pub fn sync_single_thread_history(
    agent: &ureq::Agent,
    session: &ZaloSession,
    ws_hub: &WsCommandHub,
    store: &Arc<Mutex<ChatStore>>,
    cache_dir: &std::path::Path,
    cancel_flag: &AtomicBool,
    thread_type: i32,
    thread_id: &str,
) -> Result<usize, String> {
    wait_ws_ready(ws_hub, cancel_flag, WS_RECONNECT_WAIT_MAX)?;
    session::dispose_stale_sync_if_any(ws_hub);

    let zproto = ZProtoWasm::load_or_fetch(agent, cache_dir)?;
    let identity_key = zproto.generate_key_pair()?;
    let mut seq_index: u32 = 0;

    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let mut id_cache: HashMap<String, String> = HashMap::new();
    let target_canonical = crate::zalo::auth::canonical_thread_id(
        thread_type,
        wire_id,
        &session.uid,
        &session.self_aliases,
    );

    let target_query = if let Some(global_uid) = encrypt_single_global_uid(agent, session, wire_id) {
        id_cache.insert(global_uid.clone(), wire_id.to_string());
        let prefix = if thread_type == 1 { "group" } else { "oneone" };
        SyncQuery {
            partition: format!("{prefix}_{global_uid}"),
            from: 0,
            to: MAX_SAFE_JS_INT,
            limit: UNLIMITED,
        }
    } else {
        // Fallback: ask phone for conversation list and locate matching decrypted thread_id.
        let conv_query = [SyncQuery {
            partition: String::new(),
            from: 0,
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
                confirm_timeout: Duration::from_secs(40),
                batch_timeout: Duration::from_secs(45),
                cancel_flag,
            },
            |_| {},
        )?;
        seq_index = seq_index.wrapping_add(1);

        let mut all_convs: Vec<(String, SyncProtoConversation)> = Vec::new();
        for chunk_bytes in &conv_out.chunks {
            let decoded = decode_conversation_chunk(chunk_bytes)?;
            for c in decoded.conversations {
                all_convs.push((c.partition_key(), c));
            }
        }
        let _ = resolve_missing_ids_for_batch(agent, session, &all_convs, &[], &mut id_cache)?;
        let Some((part, conv)) = all_convs.into_iter().find(|(_, c)| {
            let Some(real) = id_cache.get(&c.conv_id) else {
                return false;
            };
            let tt = c.thread_type();
            let canonical = crate::zalo::auth::canonical_thread_id(
                tt,
                real,
                &session.uid,
                &session.self_aliases,
            );
            tt == thread_type && canonical == target_canonical
        }) else {
            return Ok(0);
        };
        SyncQuery {
            partition: part,
            from: 0,
            to: conv.last_ts.max(1),
            limit: UNLIMITED,
        }
    };

    let outcome = run_message_queries_with_recovery(
        agent,
        ws_hub,
        &zproto,
        &identity_key,
        &[target_query],
        &mut seq_index,
        Duration::from_secs(35),
        Duration::from_secs(60),
        cancel_flag,
        0,
    )?;

    let dummy_slice: Vec<(String, SyncProtoConversation)> = Vec::new();
    let _ = resolve_missing_ids_for_batch(
        agent,
        session,
        &dummy_slice,
        &outcome.partitions,
        &mut id_cache,
    )?;

    let mut normalized_msgs = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut max_ts = 0i64;
    for part in &outcome.partitions {
        for m in &part.messages {
            let inc = normalize_proto_message_with_aliases(
                thread_type,
                &target_canonical,
                0,
                m,
                &session.uid,
                &session.self_aliases,
                &id_cache,
            );
            max_ts = max_ts.max(inc.ts);
            if seen_ids.insert(inc.msg_id.clone()) {
                normalized_msgs.push(inc);
            }
        }
    }

    if normalized_msgs.is_empty() {
        return Ok(0);
    }
    let touches = [(thread_type, target_canonical, max_ts)];
    let saved = store
        .lock()
        .map_err(|_| "DB lock poisoned trong sync_single_thread_history".to_string())?
        .save_synced_batch(&session.uid, &touches, &normalized_msgs)?;
    Ok(saved)
}

/// Resolves all noised IDs for a synced batch via `/api/gid/decrypt` (retrying each failed chunk once),
/// and returns the number of conversation IDs in `conv_slice` that remain unresolved.
fn resolve_missing_ids_for_batch(
    agent: &ureq::Agent,
    session: &ZaloSession,
    conv_slice: &[(String, SyncProtoConversation)],
    partitions: &[SyncProtoPartition],
    id_cache: &mut HashMap<String, String>,
) -> Result<usize, String> {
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

    if !needed.is_empty() {
        let profile_base = session.service_url("profile")?;
        let endpoint = format!("{profile_base}/api/gid/decrypt");

        for chunk in needed.chunks(GID_DECRYPT_CHUNK) {
            let global_uids_json =
                serde_json::to_string(chunk).map_err(|e| format!("Serialize globalUids lỗi: {e}"))?;
            let payload = json!({ "globalUids": global_uids_json });
            let data = match call_zalo_api(agent, session, "GET", &endpoint, &[], Some(&payload)) {
                Ok(v) => v,
                Err(first_err) => {
                    std::thread::sleep(Duration::from_millis(400));
                    call_zalo_api(agent, session, "GET", &endpoint, &[], Some(&payload))
                        .map_err(|e| format!("{first_err} (retry: {e})"))?
                }
            };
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
    }

    let unresolved_convs = conv_slice
        .iter()
        .filter(|(_, c)| {
            id_cache
                .get(&c.conv_id)
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
        })
        .count();
    Ok(unresolved_convs)
}

fn classify_proto_attach(a: &SyncProtoAttach) -> (String, String, String, String) {
    let a_type = a.attach_type.to_ascii_lowercase();
    let url = a.href.clone();
    let thumb = a.thumb.clone();
    let file_name = a.title.clone();

    let kind = if a_type.contains("sticker") {
        "sticker"
    } else if a_type.contains("video") {
        "video"
    } else if a_type.contains("voice") {
        "voice"
    } else if a_type.contains("recommended") {
        "link"
    } else if a_type.contains("photo") || a_type.contains("img") || a_type.contains("gif") || !thumb.is_empty() {
        "image"
    } else if a_type.contains("file") || (!file_name.is_empty() && !url.is_empty()) {
        "file"
    } else {
        "text"
    };

    (kind.to_string(), url, thumb, file_name)
}

/// Converts a protobuf `SyncProtoMessage` into `IncomingMessage` while matching `sender_id` against
/// all known self aliases (`uid`, `send2me_id`) and preserving multi-attachment payloads.
pub fn normalize_proto_message_with_aliases(
    thread_type: i32,
    real_thread_id: &str,
    conv_last_ts: i64,
    msg: &SyncProtoMessage,
    own_uid: &str,
    self_aliases: &[String],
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
    let is_self = crate::zalo::auth::is_self_id_with_aliases(&resolved_sender, own_uid, self_aliases);

    let raw_attachs = msg
        .meta
        .as_ref()
        .map(|meta| meta.attachs.as_slice())
        .unwrap_or(&[]);
    let attach = raw_attachs.first();
    let mut kind = "text".to_string();
    let mut text = msg.content.clone();
    let mut url = String::new();
    let mut thumb = String::new();
    let mut file_name = String::new();
    let mut deleted = false;

    if let Some(a) = attach {
        let (k, u, t, f) = classify_proto_attach(a);
        kind = k;
        url = u;
        thumb = t;
        file_name = f;

        if text.is_empty() {
            if !a.description.is_empty() {
                text = a.description.clone();
            } else if !a.title.is_empty() {
                text = a.title.clone();
            }
        }
    }

    let raw_json = if let Some(Value::Object(_)) =
        attach.and_then(|a| serde_json::from_str::<Value>(&a.params).ok())
    {
        attach
            .map(|a| a.params.clone())
            .unwrap_or_else(|| "{}".to_string())
    } else {
        "{}".to_string()
    };

    let trimmed = text.trim();
    if trimmed == "[chat.delete]" || trimmed == "[chat.undo]" {
        deleted = true;
        kind = "text".to_string();
        text = "Tin nhắn đã được thu hồi".to_string();
        url.clear();
        thumb.clear();
    } else if msg.msg_type == 6 && kind == "text" {
        kind = "voice".to_string();
        if trimmed.is_empty() || trimmed == "[6]" {
            text = "[Tin nhắn thoại]".to_string();
        }
    } else if matches!(msg.msg_type, 18 | 32) && kind == "text" {
        kind = "location".to_string();
        if trimmed.is_empty() || trimmed == "[18]" || trimmed == "[32]" {
            text = "Vị trí được chia sẻ".to_string();
        }
    } else if matches!(msg.msg_type, 20 | 26) && kind == "text" {
        kind = "system".to_string();
        if trimmed.is_empty() {
            if let Some(msg_txt) = attach
                .and_then(|a| serde_json::from_str::<Value>(&a.params).ok())
                .and_then(|v| v.get("msg").and_then(|m| m.as_str()).map(str::to_string))
                .filter(|s| !s.trim().is_empty())
            {
                text = msg_txt;
            } else {
                text = "Thông báo nhóm".to_string();
            }
        }
    } else if msg.msg_type == 24
        && thread_type == 1
        && !attach.is_some_and(|a| {
            a.params.contains("zinstantdata_id") || a.params.contains("customMsg")
        })
    {
        kind = "poll".to_string();
        if trimmed.is_empty() || trimmed == "[24]" || trimmed == "[group.poll]" {
            text = attach
                .and_then(|a| {
                    serde_json::from_str::<Value>(&a.params)
                        .ok()
                        .and_then(|v| {
                            v.get("question")
                                .or_else(|| v.get("title"))
                                .and_then(|s| s.as_str())
                                .map(str::to_string)
                        })
                        .or_else(|| (!a.title.is_empty()).then(|| a.title.clone()))
                })
                .unwrap_or_else(|| "Cuộc bình chọn trong nhóm".to_string());
        }
    } else if kind == "text" && (trimmed.is_empty() || trimmed == "[webchat]") {
        if let Some(a) = attach {
            if !a.title.trim().is_empty() && a.href.trim().is_empty() {
                kind = "system".to_string();
                text = a.title.trim().to_string();
            }
        }
    }

    let mt_str = msg.msg_type.to_string();
    crate::zalo::ws::normalize_legacy_display_fields(
        &mut kind,
        &mt_str,
        &mut text,
        &mut url,
        &mut thumb,
        &mut file_name,
        &raw_json,
    );

    // Preserve multi-attachment messages (albums/bundles) in `attachments_json` while keeping 1 DB row.
    let attachments = if raw_attachs.len() > 1 {
        raw_attachs
            .iter()
            .map(|a| {
                let (k, u, t, f) = classify_proto_attach(a);
                let item_text = if !a.description.is_empty() {
                    a.description.clone()
                } else {
                    a.title.clone()
                };
                AttachmentItem {
                    kind: k,
                    url: u,
                    thumb: t,
                    file_name: f,
                    text: item_text,
                }
            })
            .collect()
    } else {
        Vec::new()
    };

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
            thumb: String::new(),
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
        deleted,
        quote,
        attachments,
        msg_type: mt_str,
        ttl,
        raw_json,
    }
}

/// Converts a protobuf `SyncProtoMessage` into `IncomingMessage` matching `ChatStore` & `ws.rs`.
#[allow(dead_code)]
pub fn normalize_proto_message(
    thread_type: i32,
    real_thread_id: &str,
    conv_last_ts: i64,
    msg: &SyncProtoMessage,
    own_uid: &str,
    id_cache: &HashMap<String, String>,
) -> IncomingMessage {
    let aliases = if own_uid.is_empty() {
        Vec::new()
    } else {
        vec![own_uid.to_string()]
    };
    normalize_proto_message_with_aliases(
        thread_type,
        real_thread_id,
        conv_last_ts,
        msg,
        own_uid,
        &aliases,
        id_cache,
    )
}
