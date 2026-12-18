//! Pure Rust host runtime (`wasmi`) for Zalo's `libzproto_wasm_bg.<hash>.wasm` E2EE sync module.
//! Implements the exact 39 `wasm-bindgen` (`wbg.*`) host imports required by `zproto.js`,
//! caches verified `.wasm` + `.sha256` under `%LOCALAPPDATA%\ZaloLite\zproto_cache\`,
//! and provides genuine OS CSPRNG entropy (`OsRng`) plus strict memory/fuel limits.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use wasmi::{Caller, Config, Engine, Instance, Linker, Memory, Store, TypedFunc};

const ZALO_WEB_URL: &str = "https://chat.zalo.me/";
const MAX_WASM_BYTES: usize = 8 * 1024 * 1024;
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_WORKER_JS_BYTES: usize = 16 * 1024 * 1024;
/// Fuel cap per WASM call to guarantee rogue/corrupted modules cannot hang the thread.
const CALL_FUEL_LIMIT: u64 = 50_000_000;

const REQUIRED_EXPORTS: &[&str] = &[
    "memory",
    "__wbindgen_add_to_stack_pointer",
    "__wbindgen_export_0",
    "__wbindgen_export_1",
    "__wbindgen_export_2",
    "__wbindgen_export_3",
    "zprotoEd25519GenerateKeyPair",
    "zprotoed25519keypair_publicKey",
    "zprotoed25519keypair_privateKey",
    "__wbg_zprotoed25519keypair_free",
    "zprotoSync2DecryptMetadata",
    "zprotosyncmetadatadecrypted_sessionId",
    "zprotosyncmetadatadecrypted_plaintext",
    "zprotosyncmetadatadecrypted_senderIdentity",
    "zprotosyncmetadatadecrypted_sessionRecord",
    "__wbg_zprotosyncmetadatadecrypted_free",
    "zprotoSync2DecryptMessage",
    "zprotosyncmessagedecrypted_sessionId",
    "zprotosyncmessagedecrypted_plaintext",
    "__wbg_zprotosyncmessagedecrypted_free",
];

/// Ed25519 identity or ephemeral keypair produced by `libzproto`.
#[derive(Debug, Clone)]
pub struct KeyPairBytes {
    pub public_key: Vec<u8>,
    pub private_key: Vec<u8>,
}

/// Decrypted `BatchType::MetadataEmbedded` chunk holding session state and optional payload.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DecryptedMetadata {
    pub session_id: Vec<u8>,
    pub plaintext: Vec<u8>,
    pub sender_identity: Vec<u8>,
    pub session_record: Vec<u8>,
}

/// Decrypted `BatchType::Message` chunk plaintext.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DecryptedMessage {
    pub session_id: Vec<u8>,
    pub plaintext: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
enum HostFnKind {
    ReturnGlobalThis,
    RequireCrypto,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum HeapObj {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Bytes(Vec<u8>),
    /// Live window into WASM linear memory (`Uint8Array` view over `memory.buffer`).
    MemorySlice {
        offset: u32,
        len: u32,
    },
    WasmMemory,
    Array(Vec<i32>),
    Object(Vec<(i32, i32)>),
    Error {
        stack: String,
    },
    GlobalThis,
    Crypto,
    Fn(HostFnKind),
    FreeNext(usize),
}

struct WasmHostState {
    heap: Vec<HeapObj>,
    heap_next: usize,
    memory: Option<Memory>,
    last_panic: String,
    last_throw: String,
}

impl WasmHostState {
    fn new() -> Self {
        // Pre-populate slots 0..128 + 128=Undefined, 129=Null, 130=true, 131=false
        // matching wasm-bindgen's fixed reserved slot layout.
        let mut heap = vec![HeapObj::Undefined; 128];
        heap.push(HeapObj::Undefined); // 128
        heap.push(HeapObj::Null); // 129
        heap.push(HeapObj::Bool(true)); // 130
        heap.push(HeapObj::Bool(false)); // 131
        let heap_next = heap.len();
        Self {
            heap,
            heap_next,
            memory: None,
            last_panic: String::new(),
            last_throw: String::new(),
        }
    }

    fn get(&self, idx: i32) -> Option<&HeapObj> {
        usize::try_from(idx).ok().and_then(|i| self.heap.get(i))
    }

    fn add(&mut self, obj: HeapObj) -> i32 {
        if self.heap_next == self.heap.len() {
            let next = self.heap.len() + 1;
            self.heap.push(HeapObj::FreeNext(next));
        }
        let idx = self.heap_next;
        self.heap_next = match self.heap.get(idx) {
            Some(HeapObj::FreeNext(n)) => *n,
            _ => self.heap.len(),
        };
        self.heap[idx] = obj;
        idx as i32
    }

    fn take(&mut self, idx: i32) -> HeapObj {
        let Ok(u) = usize::try_from(idx) else {
            return HeapObj::Undefined;
        };
        if u >= self.heap.len() {
            return HeapObj::Undefined;
        }
        let out = self.heap[u].clone();
        if u >= 132 {
            self.heap[u] = HeapObj::FreeNext(self.heap_next);
            self.heap_next = u;
        }
        out
    }

    fn read_mem_string(&self, store_mem: &[u8], ptr: i32, len: i32) -> Result<String, String> {
        let off = usize::try_from(ptr as u32).map_err(|_| "invalid wasm ptr".to_string())?;
        let n = usize::try_from(len as u32).map_err(|_| "invalid wasm len".to_string())?;
        let end = off
            .checked_add(n)
            .ok_or_else(|| "wasm string range overflow".to_string())?;
        if end > store_mem.len() {
            return Err("wasm string out of bounds".to_string());
        }
        Ok(String::from_utf8_lossy(&store_mem[off..end]).into_owned())
    }
}

struct ZProtoInner {
    store: Store<WasmHostState>,
    instance: Instance,
    memory: Memory,
}

/// Thread-safe reusable instance of Zalo's `libzproto_wasm_bg` module inside `wasmi`.
pub struct ZProtoWasm {
    inner: Mutex<ZProtoInner>,
    pub wasm_version: String,
    #[allow(dead_code)]
    pub sha256_hex: String,
}

impl ZProtoWasm {
    /// Loads `libzproto_wasm_bg.<hash>.wasm` from `%LOCALAPPDATA%\ZaloLite\zproto_cache\`
    /// (verifying `.sha256` integrity) or fetches it from `https://chat.zalo.me/`.
    ///
    /// # Errors
    /// Returns an error if downloading, SHA-256 verification, ABI import binding,
    /// or WASM instantiation fails.
    pub fn load_or_fetch(agent: &ureq::Agent, cache_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(cache_dir)
            .map_err(|e| format!("Không tạo được thư mục cache WASM: {e}"))?;

        let (wasm_name, wasm_bytes, sha_hex) = match resolve_wasm_url_from_zalo(agent) {
            Ok(url_path) => {
                let file_name = url_path
                    .rsplit('/')
                    .next()
                    .unwrap_or("libzproto_wasm_bg.wasm")
                    .to_string();
                let cached_wasm = cache_dir.join(&file_name);
                let cached_sha = cache_dir.join(format!("{file_name}.sha256"));
                if let Some((bytes, sha)) = read_verified_cached_wasm(&cached_wasm, &cached_sha) {
                    (file_name, bytes, sha)
                } else {
                    let full_url = format!("{ZALO_WEB_URL}{url_path}");
                    let bytes = fetch_capped_bytes(agent, &full_url, MAX_WASM_BYTES)?;
                    if bytes.len() < 16 || &bytes[..4] != b"\0asm" {
                        return Err("Tệp libzproto tải từ Zalo không đúng định dạng WASM".to_string());
                    }
                    let sha = sha256_hex_of(&bytes);
                    let _ = fs::write(&cached_wasm, &bytes);
                    let _ = fs::write(&cached_sha, &sha);
                    (file_name, bytes, sha)
                }
            }
            Err(fetch_err) => {
                // Offline/fallback path: only reuse a previously SHA-256-verified cached file.
                find_latest_verified_cache(cache_dir).ok_or_else(|| {
                    format!("Không tải được libzproto từ chat.zalo.me ({fetch_err}) và không có cache hợp lệ")
                })?
            }
        };

        Self::from_bytes(&wasm_bytes, wasm_name, sha_hex)
    }

    /// Instantiates `libzproto` from validated WASM bytes and checks all required exports.
    pub fn from_bytes(bytes: &[u8], wasm_version: String, sha256_hex: String) -> Result<Self, String> {
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        let engine = Engine::new(&cfg);
        let module = wasmi::Module::new(&engine, bytes)
            .map_err(|e| format!("Nạp module WASM libzproto lỗi: {e}"))?;

        let mut store = Store::new(&engine, WasmHostState::new());
        store
            .set_fuel(CALL_FUEL_LIMIT)
            .map_err(|e| format!("Cấu hình WASM fuel lỗi: {e}"))?;

        let mut linker: Linker<WasmHostState> = Linker::new(&engine);
        register_dynamic_wbg_imports(&mut linker, &module)?;

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("Khởi tạo WASM libzproto thất bại: {e}"))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| "libzproto WASM thiếu export `memory`".to_string())?;
        store.data_mut().memory = Some(memory);

        for name in REQUIRED_EXPORTS {
            if instance.get_export(&store, name).is_none() {
                return Err(format!("libzproto WASM thiếu export bắt buộc `{name}` (Zalo có thể đã đổi phiên bản)"));
            }
        }

        Ok(Self {
            inner: Mutex::new(ZProtoInner {
                store,
                instance,
                memory,
            }),
            wasm_version,
            sha256_hex,
        })
    }

    /// Generates an Ed25519 keypair via `zprotoEd25519GenerateKeyPair`.
    pub fn generate_key_pair(&self) -> Result<KeyPairBytes, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "ZProtoWasm lock poisoned".to_string())?;
        let ptr = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let f: TypedFunc<(i32,), ()> = inst
                .get_typed_func(&*s, "zprotoEd25519GenerateKeyPair")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr,)).map_err(|e| format!("{e}"))
        })?;

        let pub_res = read_struct_bytes(&mut inner, "zprotoed25519keypair_publicKey", ptr);
        let priv_res = read_struct_bytes(&mut inner, "zprotoed25519keypair_privateKey", ptr);
        free_struct(&mut inner, "__wbg_zprotoed25519keypair_free", ptr);

        Ok(KeyPairBytes {
            public_key: pub_res?,
            private_key: priv_res?,
        })
    }

    /// Decrypts a `BatchType::MetadataEmbedded` encrypted chunk using `zprotoSync2DecryptMetadata`.
    pub fn decrypt_metadata(
        &self,
        ciphertext: &[u8],
        identity: &KeyPairBytes,
        ephemeral_private_key: &[u8],
    ) -> Result<DecryptedMetadata, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "ZProtoWasm lock poisoned".to_string())?;
        let ptr = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let (p0, l0) = alloc_and_write(s, inst, ciphertext)?;
            let (p1, l1) = alloc_and_write(s, inst, &identity.public_key)?;
            let (p2, l2) = alloc_and_write(s, inst, &identity.private_key)?;
            let (p3, l3) = alloc_and_write(s, inst, ephemeral_private_key)?;
            let f: TypedFunc<(i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32), ()> = inst
                .get_typed_func(&*s, "zprotoSync2DecryptMetadata")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr, p0, l0, p1, l1, p2, l2, p3, l3, 0, 0))
                .map_err(|e| format!("{e}"))
        })?;

        let r_sid = read_struct_bytes(&mut inner, "zprotosyncmetadatadecrypted_sessionId", ptr);
        let r_pt = read_struct_bytes(&mut inner, "zprotosyncmetadatadecrypted_plaintext", ptr);
        let r_sender =
            read_struct_bytes(&mut inner, "zprotosyncmetadatadecrypted_senderIdentity", ptr);
        let r_sess =
            read_struct_bytes(&mut inner, "zprotosyncmetadatadecrypted_sessionRecord", ptr);
        free_struct(&mut inner, "__wbg_zprotosyncmetadatadecrypted_free", ptr);

        Ok(DecryptedMetadata {
            session_id: r_sid?,
            plaintext: r_pt?,
            sender_identity: r_sender?,
            session_record: r_sess?,
        })
    }

    /// Decrypts a `BatchType::Message` encrypted chunk using `zprotoSync2DecryptMessage`.
    pub fn decrypt_message(
        &self,
        ciphertext: &[u8],
        session_record: &[u8],
    ) -> Result<DecryptedMessage, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "ZProtoWasm lock poisoned".to_string())?;
        let ptr = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let (p0, l0) = alloc_and_write(s, inst, ciphertext)?;
            let (p1, l1) = alloc_and_write(s, inst, session_record)?;
            let f: TypedFunc<(i32, i32, i32, i32, i32), ()> = inst
                .get_typed_func(&*s, "zprotoSync2DecryptMessage")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr, p0, l0, p1, l1))
                .map_err(|e| format!("{e}"))
        })?;

        let r_sid = read_struct_bytes(&mut inner, "zprotosyncmessagedecrypted_sessionId", ptr);
        let r_pt = read_struct_bytes(&mut inner, "zprotosyncmessagedecrypted_plaintext", ptr);
        free_struct(&mut inner, "__wbg_zprotosyncmessagedecrypted_free", ptr);

        Ok(DecryptedMessage {
            session_id: r_sid?,
            plaintext: r_pt?,
        })
    }

    /// Local test helper wrapping `zprotoSync2CreateMetadataCipher` (`plaintext` first, matching JS export ABI).
    #[allow(dead_code)]
    pub fn debug_create_metadata_cipher(
        &self,
        sender_id: &KeyPairBytes,
        receiver_id_pub: &[u8],
        receiver_ephem_pub: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "ZProtoWasm lock poisoned".to_string())?;
        let ptr = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let (p0, l0) = alloc_and_write(s, inst, plaintext)?;
            let (p1, l1) = alloc_and_write(s, inst, &sender_id.public_key)?;
            let (p2, l2) = alloc_and_write(s, inst, &sender_id.private_key)?;
            let (p3, l3) = alloc_and_write(s, inst, receiver_id_pub)?;
            let (p4, l4) = alloc_and_write(s, inst, receiver_ephem_pub)?;
            let f: TypedFunc<
                (i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32),
                (),
            > = inst
                .get_typed_func(&*s, "zprotoSync2CreateMetadataCipher")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr, p0, l0, p1, l1, p2, l2, p3, l3, p4, l4, 0, 0))
                .map_err(|e| format!("{e}"))
        })?;
        let ct = read_struct_bytes(&mut inner, "zprotosyncmetadataencrypted_ciphertext", ptr);
        let enc_sess = read_struct_bytes(&mut inner, "zprotosyncmetadataencrypted_sessionRecord", ptr);
        free_struct(&mut inner, "__wbg_zprotosyncmetadataencrypted_free", ptr);
        let _ = enc_sess;
        ct
    }

    /// Local test helper returning `(ciphertext, sender_session_record)` for full roundtrip checks.
    #[allow(dead_code)]
    pub fn debug_create_metadata_and_message_cipher(
        &self,
        sender_id: &KeyPairBytes,
        receiver_id_pub: &[u8],
        receiver_ephem_pub: &[u8],
        meta_pt: &[u8],
        msg_pt: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "ZProtoWasm lock poisoned".to_string())?;
        let ep = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let (p0, l0) = alloc_and_write(s, inst, meta_pt)?;
            let (p1, l1) = alloc_and_write(s, inst, &sender_id.public_key)?;
            let (p2, l2) = alloc_and_write(s, inst, &sender_id.private_key)?;
            let (p3, l3) = alloc_and_write(s, inst, receiver_id_pub)?;
            let (p4, l4) = alloc_and_write(s, inst, receiver_ephem_pub)?;
            let f: TypedFunc<
                (i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32),
                (),
            > = inst
                .get_typed_func(&*s, "zprotoSync2CreateMetadataCipher")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr, p0, l0, p1, l1, p2, l2, p3, l3, p4, l4, 0, 0))
                .map_err(|e| format!("{e}"))
        })?;
        let meta_ct = read_struct_bytes(&mut inner, "zprotosyncmetadataencrypted_ciphertext", ep);
        let sender_sess = read_struct_bytes(&mut inner, "zprotosyncmetadataencrypted_sessionRecord", ep);
        free_struct(&mut inner, "__wbg_zprotosyncmetadataencrypted_free", ep);
        let meta_ct = meta_ct?;
        let sender_sess = sender_sess?;

        let em = call_for_pointer(&mut inner, |s, inst, ret_ptr| {
            let (p0, l0) = alloc_and_write(s, inst, msg_pt)?;
            let (p1, l1) = alloc_and_write(s, inst, &sender_sess)?;
            let f: TypedFunc<(i32, i32, i32, i32, i32), ()> = inst
                .get_typed_func(&*s, "zprotoSync2EncryptMessage")
                .map_err(|e| format!("{e}"))?;
            f.call(s, (ret_ptr, p0, l0, p1, l1))
                .map_err(|e| format!("{e}"))
        })?;
        let msg_ct = read_struct_bytes(&mut inner, "zprotosyncmessageencrypted_ciphertext", em);
        free_struct(&mut inner, "__wbg_zprotosyncmessageencrypted_free", em);
        Ok((meta_ct, msg_ct?))
    }
}

fn alloc_and_write(
    store: &mut Store<WasmHostState>,
    instance: &Instance,
    data: &[u8],
) -> Result<(i32, i32), String> {
    let malloc: TypedFunc<(i32, i32), i32> = instance
        .get_typed_func(&*store, "__wbindgen_export_2")
        .map_err(|e| format!("{e}"))?;
    let len = i32::try_from(data.len()).map_err(|_| "WASM payload quá lớn".to_string())?;
    let ptr = malloc
        .call(&mut *store, (len.max(1), 1))
        .map_err(|e| format!("WASM malloc failed: {e}"))?;
    if !data.is_empty() {
        let mem = store
            .data()
            .memory
            .ok_or_else(|| "missing wasm memory".to_string())?;
        let start = usize::try_from(ptr as u32).map_err(|_| "bad alloc ptr".to_string())?;
        let end = start + data.len();
        let mem_slice = mem.data_mut(&mut *store);
        if end > mem_slice.len() {
            return Err("WASM alloc ngoài biên linear memory".to_string());
        }
        mem_slice[start..end].copy_from_slice(data);
    }
    Ok((ptr, len))
}

fn call_for_pointer<F>(inner: &mut ZProtoInner, f: F) -> Result<i32, String>
where
    F: FnOnce(&mut Store<WasmHostState>, &Instance, i32) -> Result<(), String>,
{
    let _ = inner.store.set_fuel(CALL_FUEL_LIMIT);
    inner.store.data_mut().last_panic.clear();
    inner.store.data_mut().last_throw.clear();

    let add_sp: TypedFunc<(i32,), i32> = inner
        .instance
        .get_typed_func(&inner.store, "__wbindgen_add_to_stack_pointer")
        .map_err(|e| format!("{e}"))?;
    let ret_ptr = add_sp
        .call(&mut inner.store, (-16,))
        .map_err(|e| format!("WASM stack push error: {e}"))?;

    let call_res = f(&mut inner.store, &inner.instance, ret_ptr);
    if let Err(err) = call_res {
        let _ = add_sp.call(&mut inner.store, (16,));
        let panic_detail = inner.store.data().last_panic.clone();
        let throw_detail = inner.store.data().last_throw.clone();
        let detail = if !panic_detail.is_empty() {
            panic_detail
        } else if !throw_detail.is_empty() {
            throw_detail
        } else {
            err
        };
        return Err(format!("libzproto bị crash/trap: {detail}"));
    }

    let (value, error_idx, is_error) = {
        let mem_data = inner.memory.data(&inner.store);
        let rp = usize::try_from(ret_ptr as u32).map_err(|_| "invalid ret_ptr".to_string())?;
        if rp + 12 > mem_data.len() {
            let _ = add_sp.call(&mut inner.store, (16,));
            return Err("ret_ptr ngoài biên memory".to_string());
        }
        let val = i32::from_le_bytes(mem_data[rp..rp + 4].try_into().unwrap());
        let err = i32::from_le_bytes(mem_data[rp + 4..rp + 8].try_into().unwrap());
        let is_err = i32::from_le_bytes(mem_data[rp + 8..rp + 12].try_into().unwrap());
        (val, err, is_err)
    };
    let _ = add_sp.call(&mut inner.store, (16,));

    if is_error != 0 {
        let thrown = inner.store.data_mut().take(error_idx);
        let detail = match thrown {
            HeapObj::Str(s) => s,
            HeapObj::Object(pairs) => {
                let parts: Vec<String> = pairs
                    .into_iter()
                    .map(|(k, v)| {
                        let ks = match inner.store.data().get(k) {
                            Some(HeapObj::Str(s)) => s.clone(),
                            other => format!("{other:?}"),
                        };
                        let vs = match inner.store.data().get(v) {
                            Some(HeapObj::Str(s)) => s.clone(),
                            Some(HeapObj::Number(n)) => format!("{n}"),
                            other => format!("{other:?}"),
                        };
                        format!("{ks}={vs}")
                    })
                    .collect();
                parts.join(", ")
            }
            HeapObj::Error { stack } => {
                if stack.is_empty() {
                    "Unknown WASM error".to_string()
                } else {
                    stack
                }
            }
            other => format!("{other:?}"),
        };
        return Err(format!("libzproto báo lỗi giải mã: {detail}"));
    }

    Ok(value)
}

fn read_struct_bytes(inner: &mut ZProtoInner, getter: &str, ptr: i32) -> Result<Vec<u8>, String> {
    let f: TypedFunc<(i32,), i32> = inner
        .instance
        .get_typed_func(&inner.store, getter)
        .map_err(|e| format!("{e}"))?;
    let idx = f
        .call(&mut inner.store, (ptr,))
        .map_err(|e| format!("{getter} failed: {e}"))?;
    let obj = inner.store.data_mut().take(idx);
    match obj {
        HeapObj::Bytes(v) => Ok(v),
        HeapObj::Str(s) => Ok(s.into_bytes()),
        HeapObj::MemorySlice { offset, len } => {
            let mem = inner.memory.data(&inner.store);
            let start = offset as usize;
            let end = start.saturating_add(len as usize);
            if end > mem.len() {
                return Err(format!("{getter}: slice out of bounds"));
            }
            Ok(mem[start..end].to_vec())
        }
        _ => Err(format!("{getter}: giá trị trả về không phải byte array")),
    }
}

fn free_struct(inner: &mut ZProtoInner, free_fn: &str, ptr: i32) {
    if let Ok(f) = inner.instance.get_typed_func::<(i32, i32), ()>(&inner.store, free_fn) {
        let _ = f.call(&mut inner.store, (ptr, 0));
    }
}

fn fill_os_random_into_heap_obj(
    caller: &mut Caller<'_, WasmHostState>,
    target_idx: i32,
) -> Result<(), String> {
    let mem = caller
        .data()
        .memory
        .ok_or_else(|| "missing wasm memory".to_string())?;
    let (mem_bytes, state) = mem.data_and_store_mut(caller);
    let Some(obj) = usize::try_from(target_idx)
        .ok()
        .and_then(|i| state.heap.get_mut(i))
    else {
        return Err("random target missing from heap".to_string());
    };
    match obj {
        HeapObj::MemorySlice { offset, len } => {
            let start = *offset as usize;
            let end = start
                .checked_add(*len as usize)
                .ok_or_else(|| "random memory slice overflow".to_string())?;
            if end > mem_bytes.len() {
                return Err("random memory slice out of bounds".to_string());
            }
            OsRng.fill_bytes(&mut mem_bytes[start..end]);
            Ok(())
        }
        HeapObj::Bytes(vec) => {
            OsRng.fill_bytes(vec);
            Ok(())
        }
        _ => Err("getRandomValues/randomFillSync target is not a Uint8Array".to_string()),
    }
}

fn register_dynamic_wbg_imports(
    linker: &mut Linker<WasmHostState>,
    module: &wasmi::Module,
) -> Result<(), String> {
    for imp in module.imports() {
        let mod_name = imp.module();
        let name = imp.name();
        if mod_name != "wbg" {
            return Err(format!("libzproto WASM có import module lạ: {mod_name}.{name}"));
        }
        let base = strip_wbg_hash(name);
        match base {
            "__wbindgen_object_drop_ref" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, idx: i32| {
                        caller.data_mut().take(idx);
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_object_clone_ref" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, idx: i32| -> i32 {
                        let obj = caller.data().get(idx).cloned().unwrap_or(HeapObj::Undefined);
                        caller.data_mut().add(obj)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_string_new" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
                        let s = if let Some(mem) = caller.data().memory {
                            caller
                                .data()
                                .read_mem_string(mem.data(&caller), ptr, len)
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        caller.data_mut().add(HeapObj::Str(s))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_number_new" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, n: f64| -> i32 {
                        caller.data_mut().add(HeapObj::Number(n))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_new_78feb108b6472713" | "__wbg_new_78feb108b6472713_base" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::Array(Vec::new()))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_push" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, arr: i32, val: i32| -> i32 {
                        if let Some(HeapObj::Array(vec)) = usize::try_from(arr).ok().and_then(|i| caller.data_mut().heap.get_mut(i)) {
                            vec.push(val);
                            vec.len() as i32
                        } else {
                            0
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_new_405e22f390576ce2" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::Object(Vec::new()))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_set_3f1d0b984ed272ed" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, obj: i32, k: i32, v: i32| {
                        let key = caller.data_mut().take(k);
                        let val = caller.data_mut().take(v);
                        let k_idx = caller.data_mut().add(key);
                        let v_idx = caller.data_mut().add(val);
                        if let Some(HeapObj::Object(map)) = usize::try_from(obj).ok().and_then(|i| caller.data_mut().heap.get_mut(i)) {
                            map.push((k_idx, v_idx));
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_memory" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::WasmMemory)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_buffer" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, _m: i32| -> i32 {
                        caller.data_mut().add(HeapObj::WasmMemory)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_newwithbyteoffsetandlength" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, _buf: i32, offset: i32, len: i32| -> i32 {
                        caller.data_mut().add(HeapObj::MemorySlice {
                            offset: offset as u32,
                            len: len as u32,
                        })
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_newwithlength" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, len: i32| -> i32 {
                        let size = usize::try_from(len as u32).unwrap_or(0).min(MAX_WASM_BYTES);
                        caller.data_mut().add(HeapObj::Bytes(vec![0u8; size]))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_new_a12002a7f91c75be" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, src_idx: i32| -> i32 {
                        let mem = caller.data().memory;
                        let copied = match caller.data().get(src_idx).cloned() {
                            Some(HeapObj::Bytes(v)) => v,
                            Some(HeapObj::MemorySlice { offset, len }) => {
                                if let Some(m) = mem {
                                    let data = m.data(&caller);
                                    let s = offset as usize;
                                    let e = s.saturating_add(len as usize).min(data.len());
                                    if s <= e { data[s..e].to_vec() } else { Vec::new() }
                                } else {
                                    Vec::new()
                                }
                            }
                            _ => Vec::new(),
                        };
                        caller.data_mut().add(HeapObj::Bytes(copied))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_subarray" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, arr_idx: i32, begin: i32, end: i32| -> i32 {
                        let b = begin as u32;
                        let e = end as u32;
                        let new_obj = match caller.data().get(arr_idx).cloned() {
                            Some(HeapObj::MemorySlice { offset, len }) => {
                                let clamped_b = b.min(len);
                                let clamped_e = e.min(len).max(clamped_b);
                                HeapObj::MemorySlice {
                                    offset: offset.saturating_add(clamped_b),
                                    len: clamped_e - clamped_b,
                                }
                            }
                            Some(HeapObj::Bytes(v)) => {
                                let cb = (b as usize).min(v.len());
                                let ce = (e as usize).min(v.len()).max(cb);
                                HeapObj::Bytes(v[cb..ce].to_vec())
                            }
                            _ => HeapObj::Undefined,
                        };
                        caller.data_mut().add(new_obj)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_set_65595bdd868b3009" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, dst_idx: i32, src_idx: i32, offset: i32| {
                        let mem = caller.data().memory;
                        let src_bytes = match caller.data().get(src_idx).cloned() {
                            Some(HeapObj::Bytes(v)) => v,
                            Some(HeapObj::MemorySlice { offset: so, len: sl }) => {
                                if let Some(m) = mem {
                                    let d = m.data(&caller);
                                    let s = so as usize;
                                    let e = s.saturating_add(sl as usize).min(d.len());
                                    if s <= e { d[s..e].to_vec() } else { Vec::new() }
                                } else {
                                    Vec::new()
                                }
                            }
                            _ => Vec::new(),
                        };
                        let off = offset as u32 as usize;
                        if let Some(m) = mem {
                            let (mem_bytes, state) = m.data_and_store_mut(&mut caller);
                            if let Some(dst) = usize::try_from(dst_idx).ok().and_then(|i| state.heap.get_mut(i)) {
                                match dst {
                                    HeapObj::MemorySlice { offset: doff, len: dlen } => {
                                        let dst_start = (*doff as usize).saturating_add(off);
                                        let dst_end = dst_start.saturating_add(src_bytes.len());
                                        let max_end = (*doff as usize).saturating_add(*dlen as usize);
                                        if dst_end <= max_end && dst_end <= mem_bytes.len() {
                                            mem_bytes[dst_start..dst_end].copy_from_slice(&src_bytes);
                                        }
                                    }
                                    HeapObj::Bytes(vec) => {
                                        let dst_end = off.saturating_add(src_bytes.len());
                                        if dst_end <= vec.len() {
                                            vec[off..dst_end].copy_from_slice(&src_bytes);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_new_8a6f238a6ece86ea" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::Error { stack: String::new() })
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_stack" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, ret: i32, err_idx: i32| {
                        let stack = match caller.data().get(err_idx) {
                            Some(HeapObj::Error { stack }) => stack.clone(),
                            _ => String::new(),
                        };
                        let bytes = stack.into_bytes();
                        if let Some(mem) = caller.data().memory {
                            // Keep stack write non-reentrant and safe when empty
                            let _ = (mem, ret, bytes);
                        }
                        if let Some(mem) = caller.data().memory {
                            let d = mem.data_mut(&mut caller);
                            let rp = ret as u32 as usize;
                            if rp + 8 <= d.len() {
                                d[rp..rp + 4].copy_from_slice(&0i32.to_le_bytes());
                                d[rp + 4..rp + 8].copy_from_slice(&0i32.to_le_bytes());
                            }
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_error" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, ptr: i32, len: i32| {
                        if let Some(mem) = caller.data().memory {
                            let msg = caller
                                .data()
                                .read_mem_string(mem.data(&caller), ptr, len)
                                .unwrap_or_else(|_| "libzproto panic".to_string());
                            caller.data_mut().last_panic = msg;
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_throw" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, ptr: i32, len: i32| -> Result<(), wasmi::Error> {
                        if let Some(mem) = caller.data().memory {
                            let msg = caller
                                .data()
                                .read_mem_string(mem.data(&caller), ptr, len)
                                .unwrap_or_else(|_| "libzproto throw".to_string());
                            caller.data_mut().last_throw = msg.clone();
                            return Err(wasmi::Error::new(msg));
                        }
                        Err(wasmi::Error::new("libzproto throw"))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_static_accessor_GLOBAL" | "__wbg_static_accessor_GLOBAL_THIS" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::GlobalThis)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_static_accessor_SELF" | "__wbg_static_accessor_WINDOW" => {
                linker
                    .func_wrap("wbg", name, |_caller: Caller<'_, WasmHostState>| -> i32 { 0 })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_crypto" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, obj: i32| -> i32 {
                        if matches!(caller.data().get(obj), Some(HeapObj::GlobalThis)) {
                            caller.data_mut().add(HeapObj::Crypto)
                        } else {
                            0
                        }
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_msCrypto" | "__wbg_process" | "__wbg_versions" | "__wbg_node" => {
                linker
                    .func_wrap("wbg", name, |_caller: Caller<'_, WasmHostState>, _obj: i32| -> i32 { 0 })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_require" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>| -> i32 {
                        caller.data_mut().add(HeapObj::Fn(HostFnKind::RequireCrypto))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_is_object" => {
                linker
                    .func_wrap("wbg", name, |caller: Caller<'_, WasmHostState>, idx: i32| -> i32 {
                        let yes = !matches!(
                            caller.data().get(idx),
                            None | Some(HeapObj::Undefined)
                                | Some(HeapObj::Null)
                                | Some(HeapObj::Bool(_))
                                | Some(HeapObj::Number(_))
                                | Some(HeapObj::Str(_))
                                | Some(HeapObj::Fn(_))
                                | Some(HeapObj::FreeNext(_))
                        );
                        i32::from(yes)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_is_undefined" => {
                linker
                    .func_wrap("wbg", name, |caller: Caller<'_, WasmHostState>, idx: i32| -> i32 {
                        i32::from(matches!(caller.data().get(idx), None | Some(HeapObj::Undefined)))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_is_string" => {
                linker
                    .func_wrap("wbg", name, |caller: Caller<'_, WasmHostState>, idx: i32| -> i32 {
                        i32::from(matches!(caller.data().get(idx), Some(HeapObj::Str(_))))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbindgen_is_function" => {
                linker
                    .func_wrap("wbg", name, |caller: Caller<'_, WasmHostState>, idx: i32| -> i32 {
                        i32::from(matches!(caller.data().get(idx), Some(HeapObj::Fn(_))))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_newnoargs" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, _ptr: i32, _len: i32| -> i32 {
                        caller.data_mut().add(HeapObj::Fn(HostFnKind::ReturnGlobalThis))
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_call_672a4d21634d4a24" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, fn_idx: i32, _this: i32| -> i32 {
                        let out = match caller.data().get(fn_idx).cloned() {
                            Some(HeapObj::Fn(HostFnKind::ReturnGlobalThis)) => HeapObj::GlobalThis,
                            Some(HeapObj::Fn(HostFnKind::RequireCrypto)) => HeapObj::Crypto,
                            _ => HeapObj::Undefined,
                        };
                        caller.data_mut().add(out)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_call_7cccdd69e0791ae2" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, fn_idx: i32, _this: i32, _arg: i32| -> i32 {
                        let out = match caller.data().get(fn_idx).cloned() {
                            Some(HeapObj::Fn(HostFnKind::ReturnGlobalThis)) => HeapObj::GlobalThis,
                            Some(HeapObj::Fn(HostFnKind::RequireCrypto)) => HeapObj::Crypto,
                            _ => HeapObj::Undefined,
                        };
                        caller.data_mut().add(out)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_apply" => {
                linker
                    .func_wrap("wbg", name, |_caller: Caller<'_, WasmHostState>, _fn: i32, _this: i32, _args: i32| -> i32 {
                        0
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_getRandomValues" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, _crypto: i32, arr: i32| -> Result<(), wasmi::Error> {
                        fill_os_random_into_heap_obj(&mut caller, arr)
                            .map_err(wasmi::Error::new)
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            "__wbg_randomFillSync" => {
                linker
                    .func_wrap("wbg", name, |mut caller: Caller<'_, WasmHostState>, _crypto: i32, arr: i32| -> Result<(), wasmi::Error> {
                        fill_os_random_into_heap_obj(&mut caller, arr)
                            .map_err(wasmi::Error::new)?;
                        caller.data_mut().take(arr);
                        Ok(())
                    })
                    .map_err(|e| format!("{e}"))?;
            }
            other => {
                return Err(format!(
                    "libzproto WASM yêu cầu import chưa hỗ trợ: wbg.{name} (base={other})"
                ));
            }
        }
    }
    Ok(())
}

/// Normalizes exact `wasm-bindgen` hashed symbol names while keeping unambiguous hashes intact.
fn strip_wbg_hash(name: &str) -> &str {
    // Keep exact multi-overload names (`new_78feb...`, `new_a1200...`, `new_405e2...`, `new_8a6f2...`,
    // `set_65595...`, `set_3f1d0...`, `call_672a4...`, `call_7cccd...`) while stripping hash on standard names.
    const EXACT: &[&str] = &[
        "__wbg_new_78feb108b6472713",
        "__wbg_new_405e22f390576ce2",
        "__wbg_new_a12002a7f91c75be",
        "__wbg_new_8a6f238a6ece86ea",
        "__wbg_set_3f1d0b984ed272ed",
        "__wbg_set_65595bdd868b3009",
        "__wbg_call_672a4d21634d4a24",
        "__wbg_call_7cccdd69e0791ae2",
    ];
    if EXACT.contains(&name) {
        return name;
    }
    if let Some((prefix, suffix)) = name.rsplit_once('_') {
        if suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return prefix;
        }
    }
    name
}

fn resolve_wasm_url_from_zalo(agent: &ureq::Agent) -> Result<String, String> {
    let html = fetch_capped_string(agent, ZALO_WEB_URL, MAX_HTML_BYTES)?;
    let worker_name = extract_hex_asset(&html, "sync-v2-worker.", ".js")
        .ok_or_else(|| "Không tìm thấy sync-v2-worker.<hash>.js trên chat.zalo.me".to_string())?;
    let worker_url = format!("{ZALO_WEB_URL}{worker_name}");
    let worker_js = fetch_capped_string(agent, &worker_url, MAX_WORKER_JS_BYTES)?;
    let wasm_path = extract_hex_asset(&worker_js, "libs/libzproto_wasm_bg.", ".wasm")
        .ok_or_else(|| "Không tìm thấy libs/libzproto_wasm_bg.<hash>.wasm trong worker".to_string())?;
    Ok(wasm_path)
}

fn extract_hex_asset(haystack: &str, prefix: &str, suffix: &str) -> Option<String> {
    let mut start_from = 0;
    while let Some(pos) = haystack[start_from..].find(prefix) {
        let abs_start = start_from + pos;
        let rest = &haystack[abs_start + prefix.len()..];
        if let Some(end_pos) = rest.find(suffix) {
            let hash = &rest[..end_pos];
            if !hash.is_empty() && hash.len() <= 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(format!("{prefix}{hash}{suffix}"));
            }
        }
        start_from = abs_start + prefix.len();
    }
    None
}

fn fetch_capped_string(agent: &ureq::Agent, url: &str, cap: usize) -> Result<String, String> {
    let bytes = fetch_capped_bytes(agent, url, cap)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn fetch_capped_bytes(agent: &ureq::Agent, url: &str, cap: usize) -> Result<Vec<u8>, String> {
    let resp = agent
        .get(url)
        .set("Referer", ZALO_WEB_URL)
        .call()
        .map_err(|e| format!("GET {url} thất bại: {e}"))?;
    let mut out = Vec::new();
    resp.into_reader()
        .take((cap + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("Đọc phản hồi {url} thất bại: {e}"))?;
    if out.len() > cap {
        return Err(format!("Tài nguyên {url} vượt giới hạn {cap} bytes"));
    }
    Ok(out)
}

fn sha256_hex_of(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_verified_cached_wasm(wasm_path: &Path, sha_path: &Path) -> Option<(Vec<u8>, String)> {
    let expected_sha = fs::read_to_string(sha_path).ok()?.trim().to_ascii_lowercase();
    if expected_sha.len() != 64 {
        return None;
    }
    let bytes = fs::read(wasm_path).ok()?;
    let actual_sha = sha256_hex_of(&bytes);
    if actual_sha != expected_sha {
        // Tampered or truncated cache: remove both files cleanly so fresh download occurs.
        let _ = fs::remove_file(wasm_path);
        let _ = fs::remove_file(sha_path);
        return None;
    }
    Some((bytes, actual_sha))
}

fn find_latest_verified_cache(cache_dir: &Path) -> Option<(String, Vec<u8>, String)> {
    let entries = fs::read_dir(cache_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf, PathBuf, String)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("wasm") {
            let name = p.file_name()?.to_string_lossy().into_owned();
            let sha_p = cache_dir.join(format!("{name}.sha256"));
            if let Ok(meta) = entry.metadata() {
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                candidates.push((mtime, p, sha_p, name));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, wp, sp, name) in candidates {
        if let Some((bytes, sha)) = read_verified_cached_wasm(&wp, &sp) {
            return Some((name, bytes, sha));
        }
    }
    None
}
