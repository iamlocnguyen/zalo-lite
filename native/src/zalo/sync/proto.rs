//! Minimal protobuf wire-format decoder for Zalo's `Sync2.Conversation.SyncChunk`
//! and `Sync2.Message.SyncChunk` payloads (1:1 port of `zca-js/dist/sync/proto.js`).

/// Conversation kind inside synced conversation chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncConversationType {
    Unspecified = 0,
    OneOne = 1,
    Group = 2,
}

impl SyncConversationType {
    fn from_u64(v: u64) -> Self {
        match v {
            1 => Self::OneOne,
            2 => Self::Group,
            _ => Self::Unspecified,
        }
    }
}

/// Decoded conversation summary entry (`proto.Sync2.Conversation.Conversation`).
#[derive(Debug, Clone, Default)]
pub struct SyncProtoConversation {
    /// Noised (global) ID of the conversation; must be resolved via `/api/gid/decrypt`.
    pub conv_id: String,
    pub conv_type: i32,
    pub responded_by_me: bool,
    pub last_ts: i64,
    pub last_global_id: String,
    pub last_client_id: String,
}

impl SyncProtoConversation {
    /// Returns the partition string used to query `type="message"` batches (`oneone/<id>` or `group/<id>`).
    pub fn partition_key(&self) -> String {
        let prefix = if SyncConversationType::from_u64(self.conv_type as u64) == SyncConversationType::Group {
            "group"
        } else {
            "oneone"
        };
        format!("{prefix}/{}", self.conv_id)
    }

    /// Maps protobuf `convType` to SQLite `thread_type` (`0` = 1-1, `1` = Group).
    pub fn thread_type(&self) -> i32 {
        i32::from(SyncConversationType::from_u64(self.conv_type as u64) == SyncConversationType::Group)
    }
}

/// Decoded batch of synced conversations.
#[derive(Debug, Clone, Default)]
pub struct SyncProtoConversationChunk {
    pub platform: i32,
    pub conversations: Vec<SyncProtoConversation>,
}

/// Attachment descriptor attached to synced message metadata.
#[derive(Debug, Clone, Default)]
pub struct SyncProtoAttach {
    pub attach_type: String,
    pub ext_info: String,
    pub action: String,
    pub params: String,
    pub title: String,
    pub href: String,
    pub thumb: String,
    pub description: String,
    pub cat_id: i32,
    pub id: i32,
    pub child_number: i32,
    pub remains: String,
    pub zinstant_data: String,
    pub zinstant_msg: String,
}

/// Group `@mention` span inside synced metadata (`uid` is noised unless `"-1"` for `@All`).
#[derive(Debug, Clone, Default)]
pub struct SyncProtoMention {
    pub uid: String,
    pub pos: i32,
    pub len: i32,
    pub mention_type: i32,
}

/// Quoted reply snippet inside synced metadata (`owner_id` is noised).
#[derive(Debug, Clone, Default)]
pub struct SyncProtoQuote {
    pub attach: String,
    pub owner_id: String,
    pub ts: i64,
    pub from_d: String,
    pub cli_msg_id: String,
    pub global_msg_id: String,
    pub msg: String,
    pub cli_msg_type: i32,
    pub ttl: i64,
    pub partial_quote: String,
}

/// Optional metadata container attached to a synced message.
#[derive(Debug, Clone, Default)]
pub struct SyncProtoMeta {
    pub attachs: Vec<SyncProtoAttach>,
    pub mentions: Vec<SyncProtoMention>,
    pub reference_type: i32,
    pub reference_data: String,
    pub quote: Option<SyncProtoQuote>,
    pub prop_type: i32,
    pub prop_sub_type: i32,
    pub prop_ext: String,
    pub ttl: i64,
}

/// Single synced message (`proto.Sync2.Message.Message`).
#[derive(Debug, Clone, Default)]
pub struct SyncProtoMessage {
    /// Noised (global) ID of sender; resolved via `/api/gid/decrypt`.
    pub sender_id: String,
    pub client_id: String,
    pub msg_status: i32,
    pub msg_type: i32,
    pub timestamp: i64,
    pub global_id: String,
    pub content: String,
    pub meta: Option<SyncProtoMeta>,
}

/// Message partition corresponding to one conversation (`oneone/<id>` or `group/<id>`).
#[derive(Debug, Clone, Default)]
pub struct SyncProtoPartition {
    pub id: String,
    pub messages: Vec<SyncProtoMessage>,
}

/// Decoded batch of synced message partitions.
#[derive(Debug, Clone, Default)]
pub struct SyncProtoMessageChunk {
    pub platform: i32,
    pub partitions: Vec<SyncProtoPartition>,
}

/// Zero-copy protobuf binary wire reader with strict bounds and varint overflow guards.
struct ProtoReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ProtoReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn done(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn read_varint(&mut self) -> Result<u64, String> {
        let mut result: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            if self.pos >= self.buf.len() {
                return Err("Protobuf sync lỗi: varint bị cắt cụt".to_string());
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            result |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift > 63 {
                return Err("Protobuf sync lỗi: varint quá 64 bit".to_string());
            }
        }
    }

    fn read_tag(&mut self) -> Result<(u32, u8), String> {
        let tag = self.read_varint()?;
        let field = u32::try_from(tag >> 3)
            .map_err(|_| "Protobuf sync lỗi: field number vượt biên".to_string())?;
        let wire_type = (tag & 0x07) as u8;
        Ok((field, wire_type))
    }

    fn read_bytes(&mut self) -> Result<&'a [u8], String> {
        let len_u64 = self.read_varint()?;
        let len = usize::try_from(len_u64)
            .map_err(|_| "Protobuf sync lỗi: độ dài field vượt biên".to_string())?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "Protobuf sync lỗi: tràn offset".to_string())?;
        if end > self.buf.len() {
            return Err("Protobuf sync lỗi: dữ liệu field bị cắt cụt".to_string());
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_string(&mut self) -> Result<String, String> {
        let bytes = self.read_bytes()?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    fn skip(&mut self, wire_type: u8) -> Result<(), String> {
        match wire_type {
            0 => {
                self.read_varint()?;
                Ok(())
            }
            1 => {
                let end = self
                    .pos
                    .checked_add(8)
                    .ok_or_else(|| "Protobuf sync lỗi: tràn offset wire64".to_string())?;
                if end > self.buf.len() {
                    return Err("Protobuf sync lỗi: fixed64 bị cắt cụt".to_string());
                }
                self.pos = end;
                Ok(())
            }
            2 => {
                self.read_bytes()?;
                Ok(())
            }
            5 => {
                let end = self
                    .pos
                    .checked_add(4)
                    .ok_or_else(|| "Protobuf sync lỗi: tràn offset wire32".to_string())?;
                if end > self.buf.len() {
                    return Err("Protobuf sync lỗi: fixed32 bị cắt cụt".to_string());
                }
                self.pos = end;
                Ok(())
            }
            _ => Err(format!("Protobuf sync lỗi: wire type không hỗ trợ ({wire_type})")),
        }
    }
}

/// Decodes a `proto.Sync2.Conversation.SyncChunk` binary buffer.
pub fn decode_conversation_chunk(buf: &[u8]) -> Result<SyncProtoConversationChunk, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoConversationChunk::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 0) => out.platform = r.read_varint()? as i32,
            (2, 2) => out.conversations.push(decode_conversation(r.read_bytes()?)?),
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_conversation(buf: &[u8]) -> Result<SyncProtoConversation, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoConversation {
        last_global_id: "0".to_string(),
        last_client_id: "0".to_string(),
        ..Default::default()
    };
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.conv_id = r.read_string()?,
            (2, 0) => out.conv_type = r.read_varint()? as i32,
            (3, 0) => out.responded_by_me = r.read_varint()? != 0,
            (4, 0) => out.last_ts = r.read_varint()? as i64,
            (5, 0) => out.last_global_id = r.read_varint()?.to_string(),
            (6, 0) => out.last_client_id = r.read_varint()?.to_string(),
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

/// Decodes a `proto.Sync2.Message.SyncChunk` binary buffer.
pub fn decode_message_chunk(buf: &[u8]) -> Result<SyncProtoMessageChunk, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoMessageChunk::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 0) => out.platform = r.read_varint()? as i32,
            (2, 2) => out.partitions.push(decode_partition(r.read_bytes()?)?),
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_partition(buf: &[u8]) -> Result<SyncProtoPartition, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoPartition::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.id = r.read_string()?,
            (2, 2) => out.messages.push(decode_message(r.read_bytes()?)?),
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_message(buf: &[u8]) -> Result<SyncProtoMessage, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoMessage {
        client_id: "0".to_string(),
        global_id: "0".to_string(),
        ..Default::default()
    };
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.sender_id = r.read_string()?,
            (2, 0) => out.client_id = r.read_varint()?.to_string(),
            (3, 0) => out.msg_status = r.read_varint()? as i32,
            (4, 0) => out.msg_type = (r.read_varint()? as u32) as i32,
            (5, 0) => out.timestamp = r.read_varint()? as i64,
            (6, 0) => out.global_id = (r.read_varint()? as i64).to_string(),
            (7, 2) => out.content = r.read_string()?,
            (8, 2) => out.meta = Some(decode_meta(r.read_bytes()?)?),
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_meta(buf: &[u8]) -> Result<SyncProtoMeta, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoMeta::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.attachs.push(decode_attach(r.read_bytes()?)?),
            (2, 2) => out.mentions.push(decode_mention(r.read_bytes()?)?),
            (3, 2) => {
                let mut ref_r = ProtoReader::new(r.read_bytes()?);
                while !ref_r.done() {
                    let (rf, rwt) = ref_r.read_tag()?;
                    match (rf, rwt) {
                        (1, 0) => out.reference_type = ref_r.read_varint()? as i32,
                        (2, 2) => out.reference_data = ref_r.read_string()?,
                        (_, _) => ref_r.skip(rwt)?,
                    }
                }
            }
            (4, 2) => out.quote = Some(decode_quote(r.read_bytes()?)?),
            (5, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.done() {
                    let (pf, pwt) = pr.read_tag()?;
                    match (pf, pwt) {
                        (3, 0) => out.prop_type = pr.read_varint()? as i32,
                        (4, 0) => out.prop_sub_type = pr.read_varint()? as i32,
                        (5, 2) => out.prop_ext = pr.read_string()?,
                        (_, _) => pr.skip(pwt)?,
                    }
                }
            }
            (6, 0) => out.ttl = r.read_varint()? as i64,
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_attach(buf: &[u8]) -> Result<SyncProtoAttach, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoAttach::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.attach_type = r.read_string()?,
            (2, 2) => out.ext_info = r.read_string()?,
            (3, 2) => out.action = r.read_string()?,
            (4, 2) => out.params = r.read_string()?,
            (5, 2) => out.title = r.read_string()?,
            (6, 2) => out.href = r.read_string()?,
            (7, 2) => out.thumb = r.read_string()?,
            (8, 2) => out.description = r.read_string()?,
            (9, 0) => out.cat_id = r.read_varint()? as i32,
            (10, 0) => out.id = r.read_varint()? as i32,
            (11, 0) => out.child_number = r.read_varint()? as i32,
            (12, 2) => out.remains = r.read_string()?,
            (13, 2) => out.zinstant_data = r.read_string()?,
            (14, 2) => out.zinstant_msg = r.read_string()?,
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_mention(buf: &[u8]) -> Result<SyncProtoMention, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoMention::default();
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.uid = r.read_string()?,
            (2, 0) => out.pos = r.read_varint()? as i32,
            (3, 0) => out.len = r.read_varint()? as i32,
            (4, 0) => out.mention_type = r.read_varint()? as i32,
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}

fn decode_quote(buf: &[u8]) -> Result<SyncProtoQuote, String> {
    let mut r = ProtoReader::new(buf);
    let mut out = SyncProtoQuote {
        cli_msg_id: "0".to_string(),
        global_msg_id: "0".to_string(),
        ..Default::default()
    };
    while !r.done() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 2) => out.attach = r.read_string()?,
            (2, 2) => out.owner_id = r.read_string()?,
            (3, 0) => out.ts = r.read_varint()? as i64,
            (4, 2) => out.from_d = r.read_string()?,
            (5, 0) => out.cli_msg_id = r.read_varint()?.to_string(),
            (6, 0) => out.global_msg_id = r.read_varint()?.to_string(),
            (7, 2) => out.msg = r.read_string()?,
            (8, 0) => out.cli_msg_type = r.read_varint()? as i32,
            (9, 0) => out.ttl = r.read_varint()? as i64,
            (10, 2) => out.partial_quote = r.read_string()?,
            (_, _) => r.skip(wt)?,
        }
    }
    Ok(out)
}
