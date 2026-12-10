//! Node.js backend process supervisor + authenticated localhost HTTP/WebSocket client.
//! Keeps zero async runtime overhead by using blocking `ureq` + `tungstenite` on background threads.
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::http::Request;

use crate::models::{
    BackendState, ChatMessage, Conversation, FoundUser, GroupMember, MentionSpan, ReactionCount,
    SearchResult, StickerItem, UiEvent,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Locates the `d:\zalo` project root containing `src/server.js`.
/// Checks current directory and ancestors of the running executable.
pub fn resolve_project_root() -> Result<PathBuf, String> {
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("src").join("server.js").exists() {
            return Ok(cwd);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        while let Some(dir) = cur {
            if dir.join("src").join("server.js").exists() {
                return Ok(dir.to_path_buf());
            }
            cur = dir.parent();
        }
    }
    Err("Không tìm thấy thư mục dự án chứa src/server.js".to_string())
}

/// Manages the child `node.exe` process so closing/crashing the Rust window never leaves orphans.
pub struct BackendProcess {
    child: Child,
    // Keeping stdin open signals Node's `--stdin-watch` to stay alive until this struct drops.
    _stdin_guard: Option<ChildStdin>,
    pub host: String,
    pub origin: String,
    pub token: String,
}

impl BackendProcess {
    /// Spawns `node --max-old-space-size=80 src/server.js --stdin-watch` hidden and reads its bootstrap URL.
    pub fn spawn(project_root: &Path) -> Result<Self, String> {
        let mut child = Command::new("node")
            .args(["--max-old-space-size=80", "src/server.js", "--stdin-watch"])
            .current_dir(project_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Không thể khởi chạy node.exe: {e}"))?;

        let stdin_guard = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Không đọc được stdout từ backend Node".to_string())?;

        let mut reader = BufReader::new(stdout);
        let mut first_line = String::new();
        reader
            .read_line(&mut first_line)
            .map_err(|e| format!("Lỗi đọc URL backend: {e}"))?;

        let trimmed = first_line.trim();
        let (origin, token) = trimmed
            .split_once("/#t=")
            .ok_or_else(|| format!("URL backend không hợp lệ: '{trimmed}'"))?;
        let host = origin
            .strip_prefix("http://")
            .ok_or_else(|| format!("Origin không hợp lệ: '{origin}'"))?
            .to_string();

        // Drain any remaining stdout lines on a detached thread so the OS pipe never fills up
        thread::spawn(move || {
            let mut sink = String::new();
            while let Ok(n) = reader.read_line(&mut sink) {
                if n == 0 {
                    break;
                }
                sink.clear();
            }
        });

        Ok(Self {
            child,
            _stdin_guard: stdin_guard,
            host,
            origin: origin.to_string(),
            token: token.to_string(),
        })
    }

    /// Returns the OS PID of the managed `node.exe` child process (for memory trimming).
    pub fn child_pid(&self) -> u32 {
        self.child.id()
    }

    /// Creates a lightweight clonable HTTP/WS client handle bound to this backend instance.
    pub fn client(&self) -> ApiClient {
        ApiClient {
            host: self.host.clone(),
            origin: self.origin.clone(),
            token: self.token.clone(),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout_read(Duration::from_secs(185))
                .build(),
        }
    }
}

impl Drop for BackendProcess {
    fn drop(&mut self) {
        // Closing stdin triggers Node's graceful shutdown; follow up with kill() as safety net
        self._stdin_guard.take();
        thread::sleep(Duration::from_millis(120));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Authenticated localhost HTTP client for `src/server.js`.
#[derive(Clone)]
pub struct ApiClient {
    pub host: String,
    pub origin: String,
    pub token: String,
    agent: ureq::Agent,
}

impl ApiClient {
    /// Performs an authenticated GET request and parses JSON response.
    fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{}", self.origin, path);
        let resp = self
            .agent
            .get(&url)
            .set("Host", &self.host)
            .set("Authorization", &format!("Bearer {}", self.token))
            .call()
            .map_err(extract_ureq_error)?;
        resp.into_json::<Value>()
            .map_err(|e| format!("JSON lỗi: {e}"))
    }

    /// Performs an authenticated POST JSON request with exact `Host` and `Origin` headers.
    fn post_json(&self, path: &str, body: Value) -> Result<Value, String> {
        let url = format!("{}{}", self.origin, path);
        let resp = self
            .agent
            .post(&url)
            .set("Host", &self.host)
            .set("Origin", &self.origin)
            .set("Authorization", &format!("Bearer {}", self.token))
            .send_json(body)
            .map_err(extract_ureq_error)?;
        resp.into_json::<Value>()
            .map_err(|e| format!("JSON lỗi: {e}"))
    }

    pub fn start_qr(&self) -> Result<(), String> {
        self.post_json("/api/auth/qr", json!({})).map(|_| ())
    }

    pub fn cancel_qr(&self) -> Result<(), String> {
        self.post_json("/api/auth/qr/cancel", json!({})).map(|_| ())
    }

    pub fn reconnect(&self) -> Result<(), String> {
        self.post_json("/api/auth/reconnect", json!({})).map(|_| ())
    }

    pub fn logout(&self) -> Result<(), String> {
        self.post_json("/api/auth/logout", json!({})).map(|_| ())
    }

    pub fn list_conversations(&self, query: &str) -> Result<Vec<Conversation>, String> {
        let encoded = url_encode(query);
        let val = self.get_json(&format!("/api/conversations?q={encoded}"))?;
        serde_json::from_value(val["conversations"].clone()).map_err(|e| e.to_string())
    }

    pub fn sync_contacts(&self) -> Result<(i64, i64), String> {
        let val = self.post_json("/api/conversations/sync", json!({}))?;
        Ok((
            val["friendsCount"].as_i64().unwrap_or(0),
            val["groupsCount"].as_i64().unwrap_or(0),
        ))
    }

    pub fn sync_recent_messages(&self, days: i32) -> Result<(i64, i64), String> {
        let val = self.post_json("/api/messages/sync", json!({ "days": days }))?;
        Ok((
            val["conversationsCount"].as_i64().unwrap_or(0),
            val["messagesCount"].as_i64().unwrap_or(0),
        ))
    }

    pub fn mark_read(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.post_json(
            "/api/conversations/read",
            json!({ "threadType": thread_type, "threadId": thread_id }),
        )
        .map(|_| ())
    }

    pub fn get_messages(
        &self,
        thread_type: i32,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: i32,
    ) -> Result<Vec<ChatMessage>, String> {
        let mut path = format!(
            "/api/messages?threadType={thread_type}&threadId={}&limit={limit}",
            url_encode(thread_id)
        );
        if let Some(ts) = before_ts {
            path.push_str(&format!("&beforeTs={ts}"));
        }
        let val = self.get_json(&path)?;
        serde_json::from_value(val["messages"].clone()).map_err(|e| e.to_string())
    }

    pub fn send_text(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
    ) -> Result<(), String> {
        self.post_json(
            "/api/messages/text",
            json!({
                "threadType": thread_type,
                "threadId": thread_id,
                "text": text,
                "mentions": mentions,
                "quoteMsgId": quote_msg_id,
            }),
        )
        .map(|_| ())
    }

    pub fn send_attachment(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_path: &Path,
    ) -> Result<String, String> {
        let data = std::fs::read(file_path).map_err(|e| format!("Không đọc được tệp: {e}"))?;
        if data.is_empty() {
            return Err("Tệp rỗng (0 byte).".to_string());
        }
        if data.len() > 25 * 1024 * 1024 {
            return Err("Tệp vượt quá giới hạn 25 MB.".to_string());
        }
        let file_name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin");
        let ext = file_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "mp4" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "mkv" => "video/x-matroska",
            "avi" => "video/x-msvideo",
            "pdf" => "application/pdf",
            _ => "application/octet-stream",
        };
        let (width, height) = if ext == "png" {
            image::load_from_memory(&data)
                .map(|img| (img.width(), img.height()))
                .unwrap_or((0, 0))
        } else {
            (0, 0)
        };

        let url = format!("{}/api/messages/attachment", self.origin);
        self.agent
            .post(&url)
            .set("Host", &self.host)
            .set("Origin", &self.origin)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Content-Type", "application/octet-stream")
            .set("X-Thread-Id", thread_id)
            .set("X-Thread-Type", &thread_type.to_string())
            .set("X-File-Name", &url_encode(file_name))
            .set("X-Mime-Type", mime)
            .set("X-Image-Width", &width.to_string())
            .set("X-Image-Height", &height.to_string())
            .send_bytes(&data)
            .map_err(extract_ureq_error)?;

        Ok(file_name.to_string())
    }

    pub fn add_reaction(
        &self,
        thread_type: i32,
        thread_id: &str,
        msg_id: &str,
        icon: &str,
    ) -> Result<Vec<ReactionCount>, String> {
        let val = self.post_json(
            "/api/messages/reaction",
            json!({
                "threadType": thread_type,
                "threadId": thread_id,
                "msgId": msg_id,
                "icon": icon,
            }),
        )?;
        serde_json::from_value(val["reactions"].clone()).map_err(|e| e.to_string())
    }

    pub fn undo_message(
        &self,
        thread_type: i32,
        thread_id: &str,
        msg_id: &str,
    ) -> Result<(), String> {
        self.post_json(
            "/api/messages/undo",
            json!({ "threadType": thread_type, "threadId": thread_id, "msgId": msg_id }),
        )
        .map(|_| ())
    }

    pub fn get_group_members(&self, group_id: &str) -> Result<Vec<GroupMember>, String> {
        let val = self.get_json(&format!("/api/groups/{}/members", url_encode(group_id)))?;
        serde_json::from_value(val["members"].clone()).map_err(|e| e.to_string())
    }

    pub fn search_messages(
        &self,
        query: &str,
        thread_scope: Option<(i32, &str)>,
    ) -> Result<Vec<SearchResult>, String> {
        let mut path = format!("/api/messages/search?q={}&limit=30", url_encode(query));
        if let Some((tt, tid)) = thread_scope {
            path.push_str(&format!("&threadType={tt}&threadId={}", url_encode(tid)));
        }
        let val = self.get_json(&path)?;
        serde_json::from_value(val["results"].clone()).map_err(|e| e.to_string())
    }

    pub fn find_user_by_phone(&self, phone: &str) -> Result<FoundUser, String> {
        let val = self.post_json("/api/users/find", json!({ "phone": phone }))?;
        serde_json::from_value(val["user"].clone()).map_err(|e| e.to_string())
    }

    pub fn forward_message(
        &self,
        src_type: i32,
        src_id: &str,
        msg_id: &str,
        dst_type: i32,
        dst_ids: &[String],
    ) -> Result<i64, String> {
        let val = self.post_json(
            "/api/messages/forward",
            json!({
                "sourceThreadType": src_type,
                "sourceThreadId": src_id,
                "msgId": msg_id,
                "targetThreadType": dst_type,
                "targetThreadIds": dst_ids,
            }),
        )?;
        Ok(val["successCount"].as_i64().unwrap_or(0))
    }

    pub fn delete_message(&self, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        self.post_json(
            "/api/messages/delete",
            json!({ "threadType": thread_type, "threadId": thread_id, "msgId": msg_id }),
        )
        .map(|_| ())
    }

    pub fn toggle_pin(&self, thread_type: i32, thread_id: &str, pinned: bool) -> Result<bool, String> {
        let val = self.post_json(
            "/api/conversations/pin",
            json!({ "threadType": thread_type, "threadId": thread_id, "pinned": pinned }),
        )?;
        Ok(val["pinned"].as_bool().unwrap_or(pinned))
    }

    pub fn toggle_mute(&self, thread_type: i32, thread_id: &str, muted: bool) -> Result<bool, String> {
        let val = self.post_json(
            "/api/conversations/mute",
            json!({ "threadType": thread_type, "threadId": thread_id, "muted": muted }),
        )?;
        Ok(val["muted"].as_bool().unwrap_or(muted))
    }

    pub fn mark_unread(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.post_json(
            "/api/conversations/unread",
            json!({ "threadType": thread_type, "threadId": thread_id }),
        )
        .map(|_| ())
    }

    pub fn send_typing(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.post_json(
            "/api/messages/typing",
            json!({ "threadType": thread_type, "threadId": thread_id }),
        )
        .map(|_| ())
    }

    pub fn search_stickers(&self, keyword: &str) -> Result<Vec<StickerItem>, String> {
        let val = self.get_json(&format!("/api/stickers/search?q={}", url_encode(keyword)))?;
        serde_json::from_value(val["stickers"].clone()).map_err(|e| e.to_string())
    }

    pub fn send_sticker(
        &self,
        thread_type: i32,
        thread_id: &str,
        sticker: &StickerItem,
    ) -> Result<(), String> {
        self.post_json(
            "/api/stickers/send",
            json!({ "threadType": thread_type, "threadId": thread_id, "sticker": sticker }),
        )
        .map(|_| ())
    }

    pub fn send_friend_request(&self, user_id: &str, message: &str) -> Result<(), String> {
        self.post_json(
            "/api/friends/request",
            json!({ "userId": user_id, "message": message }),
        )
        .map(|_| ())
    }

    pub fn create_poll(
        &self,
        group_id: &str,
        question: &str,
        options: &[String],
    ) -> Result<(), String> {
        self.post_json(
            "/api/polls/create",
            json!({ "groupId": group_id, "question": question, "options": options }),
        )
        .map(|_| ())
    }

    pub fn send_card(
        &self,
        thread_type: i32,
        thread_id: &str,
        target_user_id: &str,
    ) -> Result<(), String> {
        self.post_json(
            "/api/messages/card",
            json!({ "threadType": thread_type, "threadId": thread_id, "targetUserId": target_user_id }),
        )
        .map(|_| ())
    }

    pub fn send_link(
        &self,
        thread_type: i32,
        thread_id: &str,
        link: &str,
        msg: &str,
    ) -> Result<(), String> {
        self.post_json(
            "/api/messages/link",
            json!({ "threadType": thread_type, "threadId": thread_id, "link": link, "msg": msg }),
        )
        .map(|_| ())
    }

    /// Downloads an allowlisted Zalo image via the localhost anti-SSRF media proxy.
    pub fn fetch_image_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        let url = format!("{}/api/media/proxy?url={}", self.origin, url_encode(remote_url));
        let resp = self
            .agent
            .get(&url)
            .set("Host", &self.host)
            .set("Authorization", &format!("Bearer {}", self.token))
            .call()
            .map_err(extract_ureq_error)?;
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)
            .map_err(|e| format!("Đọc ảnh lỗi: {e}"))?;
        Ok(buf)
    }
}

/// Spawns a single persistent background thread listening on `ws://127.0.0.1:<port>/ws`.
/// Triggers `ctx.request_repaint()` only when events arrive, keeping idle CPU near 0%.
pub fn spawn_ws_listener(api: ApiClient, tx: Sender<UiEvent>, ctx: egui::Context) {
    thread::spawn(move || loop {
        let ws_url = format!("ws://{}/ws", api.host);
        let req = Request::builder()
            .uri(&ws_url)
            .header("Host", &api.host)
            .header("Origin", &api.origin)
            .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
            .header("Sec-WebSocket-Version", "13")
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .body(())
            .unwrap();

        if let Ok((mut socket, _)) = tungstenite::connect(req) {
            let auth_frame = json!({ "type": "auth", "token": api.token }).to_string();
            if socket.send(tungstenite::Message::Text(auth_frame)).is_ok() {
                while let Ok(msg) = socket.read() {
                    if let tungstenite::Message::Text(txt) = msg {
                        if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                            dispatch_ws_frame(&val, &tx);
                            ctx.request_repaint();
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
    });
}

/// Maps an incoming JSON WebSocket frame to a typed `UiEvent`.
fn dispatch_ws_frame(frame: &Value, tx: &Sender<UiEvent>) {
    let event = frame["event"].as_str().unwrap_or("");
    let data = &frame["data"];
    match event {
        "auth_ok" | "state" => {
            if let Ok(st) = serde_json::from_value::<BackendState>(data.clone()) {
                let _ = tx.send(UiEvent::State(st));
            }
        }
        "contacts_synced" => {
            let _ = tx.send(UiEvent::ContactsSynced);
        }
        "sync_progress" => {
            if let Some(msg) = data["message"].as_str() {
                let _ = tx.send(UiEvent::Toast(msg.to_string()));
            }
            if data["phase"].as_str() == Some("done") {
                let _ = tx.send(UiEvent::ContactsSynced);
            }
        }
        "message" => {
            if let Ok(message) = serde_json::from_value::<ChatMessage>(data["message"].clone()) {
                let live = data["live"].as_bool().unwrap_or(false);
                let _ = tx.send(UiEvent::IncomingMessage { message, live });
            }
        }
        "undo" => {
            if let Some(id) = data["globalMsgId"].as_str() {
                let _ = tx.send(UiEvent::Undo {
                    global_msg_id: id.to_string(),
                });
            }
        }
        "reaction" => {
            if let (Some(msg_id), Ok(reactions)) = (
                data["msgId"].as_str(),
                serde_json::from_value::<Vec<ReactionCount>>(data["reactions"].clone()),
            ) {
                let _ = tx.send(UiEvent::Reaction {
                    msg_id: msg_id.to_string(),
                    reactions,
                });
            }
        }
        "typing" => {
            if let Some(tid) = data["threadId"].as_str() {
                let tt = data["threadType"].as_i64().unwrap_or(0) as i32;
                let _ = tx.send(UiEvent::Typing {
                    thread_type: tt,
                    thread_id: tid.to_string(),
                });
            }
        }
        _ => {}
    }
}

/// Extracts a concise Vietnamese error message from a `ureq::Error`.
fn extract_ureq_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(_, resp) => {
            if let Ok(v) = resp.into_json::<Value>() {
                if let Some(msg) = v["error"].as_str() {
                    return msg.to_string();
                }
            }
            "Yêu cầu thất bại".to_string()
        }
        ureq::Error::Transport(t) => format!("Lỗi kết nối cục bộ: {t}"),
    }
}

/// Minimal percent-encoder for UTF-8 query parameters and filename headers.
fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}
