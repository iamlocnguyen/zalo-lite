/**
 * Zalo Lite Vanilla JS client.
 * - Extracts the 256-bit session token from URL fragment `#t=`, stores it in sessionStorage,
 *   and strips it from the URL immediately.
 * - Uses strict DOM creation (`textContent`, never `innerHTML` on untrusted text) to prevent XSS.
 * - Caps rendered DOM messages to keep memory usage low.
 * - Supports full messaging: @mentions (@All + group members), Reply/Quote, Reactions,
 *   Undo (recall), Forward, Clipboard image paste (Ctrl+V), Drag-and-Drop upload, Lightbox, Typing.
 */
(() => {
  const MAX_DOM_MESSAGES = 100;
  const MAX_FILE_BYTES = 25 * 1024 * 1024;
  const MAX_FORWARD_TARGETS = 5;

  const REACTION_CHOICES = [
    { code: "/-heart", emoji: "❤️" },
    { code: "/-strong", emoji: "👍" },
    { code: ":>", emoji: "😂" },
    { code: ":o", emoji: "😮" },
    { code: ":-((", emoji: "😢" },
    { code: ":-h", emoji: "😠" },
  ];
  const REACTION_EMOJI_MAP = new Map(REACTION_CHOICES.map((r) => [r.code, r.emoji]));

  // Bootstrap token from fragment and scrub URL immediately
  let authToken = sessionStorage.getItem("zl_token") || "";
  if (location.hash.startsWith("#t=")) {
    authToken = location.hash.slice(3);
    sessionStorage.setItem("zl_token", authToken);
    history.replaceState(null, "", "/");
  }

  const els = {
    authScreen: document.getElementById("auth-screen"),
    authStatus: document.getElementById("auth-status"),
    qrBox: document.getElementById("qr-box"),
    qrImg: document.getElementById("qr-img"),
    btnStartQr: document.getElementById("btn-start-qr"),
    btnCancelQr: document.getElementById("btn-cancel-qr"),
    btnReconnectAuth: document.getElementById("btn-reconnect-auth"),

    appShell: document.getElementById("app-shell"),
    meAvatar: document.getElementById("me-avatar"),
    meName: document.getElementById("me-name"),
    connBadge: document.getElementById("conn-badge"),
    btnFindPhone: document.getElementById("btn-find-phone"),
    btnSyncMsgs: document.getElementById("btn-sync-msgs"),
    btnSync: document.getElementById("btn-sync"),
    btnLogout: document.getElementById("btn-logout"),
    statusBanner: document.getElementById("status-banner"),
    statusBannerText: document.getElementById("status-banner-text"),
    btnReconnectBanner: document.getElementById("btn-reconnect-banner"),
    searchInput: document.getElementById("search-input"),
    convList: document.getElementById("conv-list"),

    chatMain: document.querySelector(".chat-main"),
    chatTitle: document.getElementById("chat-title"),
    chatSubtitle: document.getElementById("chat-subtitle"),
    typingIndicator: document.getElementById("typing-indicator"),
    btnToggleMsgSearch: document.getElementById("btn-toggle-msg-search"),
    msgSearchPanel: document.getElementById("msg-search-panel"),
    msgSearchInput: document.getElementById("msg-search-input"),
    msgSearchGlobal: document.getElementById("msg-search-global"),
    btnCloseMsgSearch: document.getElementById("btn-close-msg-search"),
    msgSearchResults: document.getElementById("msg-search-results"),
    msgArea: document.getElementById("msg-area"),
    loadMoreWrap: document.getElementById("load-more-wrap"),
    btnLoadMore: document.getElementById("btn-load-more"),
    msgList: document.getElementById("msg-list"),

    replyBar: document.getElementById("reply-bar"),
    replyBarSender: document.getElementById("reply-bar-sender"),
    replyBarText: document.getElementById("reply-bar-text"),
    btnCancelReply: document.getElementById("btn-cancel-reply"),
    mentionPopup: document.getElementById("mention-popup"),

    fileInput: document.getElementById("file-input"),
    btnAttach: document.getElementById("btn-attach"),
    msgInput: document.getElementById("msg-input"),
    btnSend: document.getElementById("btn-send"),

    forwardModal: document.getElementById("forward-modal"),
    btnCloseForward: document.getElementById("btn-close-forward"),
    forwardSearch: document.getElementById("forward-search"),
    forwardList: document.getElementById("forward-list"),
    forwardCount: document.getElementById("forward-count"),
    btnConfirmForward: document.getElementById("btn-confirm-forward"),

    phoneModal: document.getElementById("phone-modal"),
    btnClosePhone: document.getElementById("btn-close-phone"),
    phoneInput: document.getElementById("phone-input"),
    btnSubmitPhone: document.getElementById("btn-submit-phone"),
    phoneResult: document.getElementById("phone-result"),

    lightbox: document.getElementById("lightbox"),
    lightboxImg: document.getElementById("lightbox-img"),
    toast: document.getElementById("toast"),
  };

  let state = { status: "idle", statusMessage: "", account: null, qrImage: null };
  let conversations = [];
  let activeThread = null; // { threadType, threadId, name }
  let activeMessages = [];
  let hasMoreHistory = false;
  let sending = false;
  let toastTimer = null;
  let typingTimer = null;
  let ws = null;
  let searchTimer = null;
  let msgSearchTimer = null;

  // Messaging feature states
  const groupMembersCache = new Map(); // groupId -> [{ userId, displayName, avatarUrl }]
  const groupMembersLoading = new Set();
  let replyTarget = null; // { msgId, senderName, text }
  let pendingMentions = []; // [{ uid, label }]
  let mentionCandidates = [];
  let mentionIndex = 0;
  let mentionTriggerStart = -1;
  let openPickerMsgId = null;

  // Forward modal state
  let forwardSourceMsg = null;
  const forwardSelected = new Map(); // key `${type}:${id}` -> { threadType, threadId }

  /**
   * Displays a temporary non-blocking toast notification.
   *
   * @param {string} text - Message to display.
   */
  function showToast(text) {
    els.toast.textContent = text;
    els.toast.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => els.toast.classList.add("hidden"), 3500);
  }

  /**
   * Executes an authenticated HTTP API call using the Bearer token.
   *
   * @param {string} path - API path starting with `/api/`.
   * @param {RequestInit} [opts] - Fetch options.
   * @returns {Promise<any>} Parsed JSON body.
   */
  async function apiFetch(path, opts = {}) {
    const headers = new Headers(opts.headers || {});
    headers.set("Authorization", `Bearer ${authToken}`);
    if (opts.body && typeof opts.body === "string" && !headers.has("Content-Type")) {
      headers.set("Content-Type", "application/json");
    }
    const res = await fetch(path, { ...opts, headers });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data.error || `HTTP ${res.status}`);
    }
    return data;
  }

  /**
   * Formats a Unix millisecond timestamp concisely for chat rows.
   *
   * @param {number} ts - Timestamp in ms.
   * @returns {string} Formatted time string.
   */
  function formatTime(ts) {
    if (!ts) return "";
    const d = new Date(ts);
    const now = new Date();
    const sameDay = d.toDateString() === now.toDateString();
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    if (sameDay) return `${hh}:${mm}`;
    return `${String(d.getDate()).padStart(2, "0")}/${String(d.getMonth() + 1).padStart(2, "0")} ${hh}:${mm}`;
  }

  /**
   * Updates the UI to match the latest backend lifecycle state.
   *
   * @param {object} nextState - Snapshot from backend.
   */
  function applyState(nextState) {
    state = nextState;
    const isLoggedIn = Boolean(state.account);

    if (!isLoggedIn) {
      els.authScreen.classList.remove("hidden");
      els.appShell.classList.add("hidden");
      els.authStatus.textContent = state.statusMessage || "Chưa đăng nhập.";

      if (state.qrImage && (state.status === "qr_ready" || state.status === "qr_scanned")) {
        els.qrImg.src = state.qrImage;
        els.qrBox.classList.remove("hidden");
      } else {
        els.qrBox.classList.add("hidden");
        els.qrImg.removeAttribute("src");
      }

      const qrActive = state.status === "qr_generating" || state.status === "qr_ready" || state.status === "qr_scanned";
      els.btnStartQr.classList.toggle("hidden", qrActive || state.status === "restoring");
      els.btnCancelQr.classList.toggle("hidden", !qrActive);
      els.btnReconnectAuth.classList.toggle("hidden", state.status !== "error");
      return;
    }

    els.authScreen.classList.add("hidden");
    els.appShell.classList.remove("hidden");
    els.meName.textContent = state.account.name || "Zalo Lite";
    renderAvatar(els.meAvatar, state.account.name, state.account.avatar);

    const online = state.status === "online";
    els.connBadge.textContent = online
      ? "Trực tuyến"
      : state.status === "reconnecting"
        ? "Đang kết nối lại..."
        : state.status === "kicked"
          ? "Bị đăng nhập nơi khác"
          : "Ngoại tuyến";
    els.connBadge.className = `conn-badge ${online ? "online" : "warn"}`;

    if (!online) {
      els.statusBannerText.textContent = state.statusMessage || "Mất kết nối Zalo.";
      els.statusBanner.classList.remove("hidden");
    } else {
      els.statusBanner.classList.add("hidden");
    }

    updateComposerAvailability();
    loadConversations();
  }

  /**
   * Renders a safe avatar (image or initial letter) inside a container element.
   *
   * @param {HTMLElement} container - Target avatar element.
   * @param {string} name - Display name for initial fallback.
   * @param {string} avatarUrl - Optional remote HTTPS avatar URL.
   */
  function renderAvatar(container, name, avatarUrl) {
    container.textContent = "";
    if (avatarUrl && /^https:\/\//i.test(avatarUrl)) {
      const img = document.createElement("img");
      img.src = avatarUrl;
      img.alt = "";
      img.loading = "lazy";
      img.onerror = () => {
        container.textContent = (name || "Z").trim().charAt(0).toUpperCase() || "Z";
      };
      container.appendChild(img);
    } else {
      container.textContent = (name || "Z").trim().charAt(0).toUpperCase() || "Z";
    }
  }

  /**
   * Enables or disables chat composer controls based on online state & active thread.
   */
  function updateComposerAvailability() {
    const canSend = Boolean(activeThread) && state.status === "online" && !sending;
    els.msgInput.disabled = !canSend;
    els.btnSend.disabled = !canSend;
    els.btnAttach.disabled = !canSend;
  }

  /**
   * Fetches and renders the conversation sidebar from SQLite.
   */
  async function loadConversations() {
    if (!state.account) return;
    try {
      const q = encodeURIComponent(els.searchInput.value.trim());
      const data = await apiFetch(`/api/conversations?q=${q}`);
      conversations = data.conversations || [];
      renderConversations();
      updateWindowTitleBadge();
    } catch (err) {
      showToast(`Không tải được danh sách hội thoại: ${err.message}`);
    }
  }

  /**
   * Updates the window title with total unread count.
   */
  function updateWindowTitleBadge() {
    const unread = conversations.reduce((sum, c) => sum + (Number(c.unreadCount) || 0), 0);
    document.title = unread > 0 ? `(${unread}) Zalo Lite` : "Zalo Lite";
  }

  /**
   * Renders the conversation list DOM cleanly using safe text nodes.
   */
  function renderConversations() {
    els.convList.textContent = "";
    if (conversations.length === 0) {
      const empty = document.createElement("li");
      empty.className = "conv-item";
      empty.textContent = "Chưa có hội thoại nào. Bấm ↻ hoặc ⬇ để đồng bộ.";
      els.convList.appendChild(empty);
      return;
    }

    const frag = document.createDocumentFragment();
    for (const c of conversations) {
      const li = document.createElement("li");
      li.className = "conv-item";
      if (activeThread && activeThread.threadId === c.threadId && activeThread.threadType === c.threadType) {
        li.classList.add("active");
      }

      const av = document.createElement("div");
      av.className = "avatar";
      renderAvatar(av, c.name, c.avatarUrl);

      const body = document.createElement("div");
      body.className = "conv-body";

      const top = document.createElement("div");
      top.className = "conv-top";
      const nameEl = document.createElement("div");
      nameEl.className = "conv-name";
      nameEl.textContent = (c.threadType === 1 ? "[Nhóm] " : "") + (c.name || c.threadId);
      const timeEl = document.createElement("div");
      timeEl.className = "conv-time";
      timeEl.textContent = formatTime(c.lastMessageTs);
      top.append(nameEl, timeEl);

      const bottom = document.createElement("div");
      bottom.className = "conv-bottom";
      const prevEl = document.createElement("div");
      prevEl.className = "conv-preview";
      prevEl.textContent = c.lastMessagePreview || "";
      bottom.appendChild(prevEl);

      if (c.unreadCount > 0) {
        const pill = document.createElement("span");
        pill.className = "unread-pill";
        pill.textContent = c.unreadCount > 99 ? "99+" : String(c.unreadCount);
        bottom.appendChild(pill);
      }

      body.append(top, bottom);
      li.append(av, body);
      li.addEventListener("click", () => selectConversation(c));
      frag.appendChild(li);
    }
    els.convList.appendChild(frag);
  }

  /**
   * Loads and caches group member profiles for `@tag` autocomplete and sender name display.
   *
   * @param {string} groupId - Target group ID.
   */
  async function loadGroupMembers(groupId) {
    if (groupMembersLoading.has(groupId)) return;
    groupMembersLoading.add(groupId);
    try {
      const data = await apiFetch(`/api/groups/${encodeURIComponent(groupId)}/members`);
      const members = data.members || [];
      groupMembersCache.set(groupId, members);
      // Refresh active messages if any sender names were still numeric IDs
      if (activeThread && activeThread.threadType === 1 && activeThread.threadId === groupId) {
        const nameMap = new Map(members.map((m) => [m.userId, m.displayName]));
        let changed = false;
        for (const m of activeMessages) {
          if (m.senderId && (!m.senderName || m.senderName === m.senderId) && nameMap.has(m.senderId)) {
            m.senderName = nameMap.get(m.senderId);
            changed = true;
          }
        }
        if (changed) renderMessages(false);
        // Refresh @mention popup immediately if user already typed '@' while members were loading
        if (els.msgInput.value.includes("@")) {
          updateMentionPopup();
        }
      }
    } catch {
      // Non-fatal: keep existing cache
    } finally {
      groupMembersLoading.delete(groupId);
    }
  }

  /**
   * Opens a conversation, resets unread count, loads latest 50 messages, and prefetches group members.
   *
   * @param {object} conv - Conversation record.
   */
  async function selectConversation(conv) {
    activeThread = { threadType: conv.threadType, threadId: conv.threadId, name: conv.name };
    clearReply();
    closeMentionPopup();
    pendingMentions = [];
    els.typingIndicator.classList.add("hidden");
    els.chatTitle.textContent = conv.name || conv.threadId;
    els.chatSubtitle.textContent = conv.threadType === 1 ? `Nhóm • ID: ${conv.threadId}` : `Cá nhân • ID: ${conv.threadId}`;
    updateComposerAvailability();

    if (conv.unreadCount > 0) {
      conv.unreadCount = 0;
      apiFetch("/api/conversations/read", {
        method: "POST",
        body: JSON.stringify({ threadType: conv.threadType, threadId: conv.threadId }),
      }).catch(() => {});
      updateWindowTitleBadge();
    }
    renderConversations();

    if (conv.threadType === 1) {
      loadGroupMembers(conv.threadId);
    }

    try {
      const data = await apiFetch(
        `/api/messages?threadType=${conv.threadType}&threadId=${encodeURIComponent(conv.threadId)}&limit=50`,
      );
      activeMessages = data.messages || [];
      hasMoreHistory = activeMessages.length === 50;
      renderMessages(true);
      els.msgInput.focus();
    } catch (err) {
      showToast(`Không tải được tin nhắn: ${err.message}`);
    }
  }

  /**
   * Loads an older page of messages using cursor pagination (`beforeTs`).
   */
  async function loadOlderMessages() {
    if (!activeThread || activeMessages.length === 0) return;
    const oldestTs = activeMessages[0].ts;
    try {
      const data = await apiFetch(
        `/api/messages?threadType=${activeThread.threadType}&threadId=${encodeURIComponent(activeThread.threadId)}&beforeTs=${oldestTs}&limit=50`,
      );
      const older = data.messages || [];
      hasMoreHistory = older.length === 50;
      if (older.length > 0) {
        activeMessages = [...older, ...activeMessages].slice(0, MAX_DOM_MESSAGES);
        renderMessages(false);
      } else {
        els.loadMoreWrap.classList.add("hidden");
      }
    } catch (err) {
      showToast(`Lỗi tải tin cũ: ${err.message}`);
    }
  }

  /**
   * Sets the active reply/quote target and reveals the reply preview bar.
   *
   * @param {object} msg - Message to reply to.
   */
  function setReply(msg) {
    replyTarget = {
      msgId: msg.msgId,
      senderName: msg.isSelf ? (state.account?.name || "Bạn") : (msg.senderName || msg.senderId || "Người gửi"),
      text: msg.text || msg.fileName || "[Tin nhắn]",
    };
    els.replyBarSender.textContent = `Đang trả lời ${replyTarget.senderName}`;
    els.replyBarText.textContent = replyTarget.text;
    els.replyBar.classList.remove("hidden");
    els.msgInput.focus();
  }

  /**
   * Clears the active reply/quote bar.
   */
  function clearReply() {
    replyTarget = null;
    els.replyBar.classList.add("hidden");
  }

  /**
   * Opens the in-app image lightbox for an HTTPS image URL.
   *
   * @param {string} url - Validated HTTPS image URL.
   */
  function openLightbox(url) {
    if (!/^https:\/\//i.test(url)) return;
    els.lightboxImg.src = url;
    els.lightbox.classList.remove("hidden");
  }

  /**
   * Renders the active message list into the DOM (strictly capped at MAX_DOM_MESSAGES).
   *
   * @param {boolean} scrollToBottom - Whether to scroll the chat view to the newest message.
   */
  function renderMessages(scrollToBottom) {
    els.loadMoreWrap.classList.toggle("hidden", !hasMoreHistory);
    els.msgList.textContent = "";

    const slice = activeMessages.slice(-MAX_DOM_MESSAGES);
    const frag = document.createDocumentFragment();

    for (const m of slice) {
      const row = document.createElement("div");
      row.className = `msg-row ${m.isSelf ? "self" : ""}`;
      row.dataset.msgId = m.msgId;

      if (!m.isSelf && m.threadType === 1 && m.senderName) {
        const sender = document.createElement("div");
        sender.className = "msg-sender";
        sender.textContent = m.senderName;
        row.appendChild(sender);
      }

      const wrap = document.createElement("div");
      wrap.className = "msg-bubble-wrap";

      const bubble = document.createElement("div");
      bubble.className = `msg-bubble ${m.deleted ? "deleted" : ""}`;

      if (m.deleted) {
        bubble.textContent = "Tin nhắn đã bị thu hồi";
      } else {
        // Quoted message preview
        if (m.quote) {
          const qBox = document.createElement("div");
          qBox.className = "quote-box";
          const qSender = document.createElement("div");
          qSender.className = "quote-sender";
          qSender.textContent = m.quote.senderName || m.quote.senderId || "Trích dẫn";
          const qText = document.createElement("div");
          qText.className = "quote-text";
          qText.textContent = m.quote.text || "[Tin nhắn]";
          qBox.append(qSender, qText);
          bubble.appendChild(qBox);
        }

        if (m.kind === "image" && (m.thumb || m.url) && /^https:\/\//i.test(m.thumb || m.url)) {
          if (m.text) {
            const caption = document.createElement("div");
            caption.textContent = m.text;
            bubble.appendChild(caption);
          }
          const img = document.createElement("img");
          img.className = "msg-img";
          img.src = m.thumb || m.url;
          img.alt = m.fileName || "Hình ảnh";
          img.loading = "lazy";
          img.addEventListener("click", () => openLightbox(m.url || m.thumb));
          bubble.appendChild(img);
        } else if (m.kind === "file" && m.url && /^https:\/\//i.test(m.url)) {
          const link = document.createElement("a");
          link.className = "msg-file-link";
          link.href = m.url;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          link.textContent = `📄 ${m.fileName || m.text || "Tải tập tin"}`;
          bubble.appendChild(link);
        } else {
          const textNode = document.createElement("div");
          textNode.textContent = m.text || (m.fileName ? `[Tệp] ${m.fileName}` : "[Tin nhắn]");
          bubble.appendChild(textNode);
        }
      }

      wrap.appendChild(bubble);

      // Hover action bar for non-deleted messages
      if (!m.deleted) {
        const actions = document.createElement("div");
        actions.className = `msg-actions ${openPickerMsgId === m.msgId ? "open" : ""}`;

        const btnReply = document.createElement("button");
        btnReply.className = "msg-act-btn";
        btnReply.title = "Trả lời";
        btnReply.textContent = "↩";
        btnReply.addEventListener("click", () => setReply(m));
        actions.appendChild(btnReply);

        const copyText = m.text || m.url || m.fileName;
        if (copyText) {
          const btnCopy = document.createElement("button");
          btnCopy.className = "msg-act-btn";
          btnCopy.title = "Sao chép";
          btnCopy.textContent = "📋";
          btnCopy.addEventListener("click", async () => {
            try {
              await navigator.clipboard.writeText(copyText);
              showToast("Đã sao chép tin nhắn.");
            } catch {
              showToast("Không thể sao chép vào clipboard.");
            }
          });
          actions.appendChild(btnCopy);
        }

        const btnReact = document.createElement("button");
        btnReact.className = "msg-act-btn";
        btnReact.title = "Thả cảm xúc";
        btnReact.textContent = "☺";
        btnReact.addEventListener("click", (ev) => {
          ev.stopPropagation();
          openPickerMsgId = openPickerMsgId === m.msgId ? null : m.msgId;
          renderMessages(false);
        });
        actions.appendChild(btnReact);

        const btnFwd = document.createElement("button");
        btnFwd.className = "msg-act-btn";
        btnFwd.title = "Chuyển tiếp";
        btnFwd.textContent = "↪";
        btnFwd.addEventListener("click", () => openForwardModal(m));
        actions.appendChild(btnFwd);

        if (m.isSelf) {
          const btnUndo = document.createElement("button");
          btnUndo.className = "msg-act-btn";
          btnUndo.title = "Thu hồi tin nhắn";
          btnUndo.textContent = "⌫";
          btnUndo.addEventListener("click", () => handleUndo(m));
          actions.appendChild(btnUndo);
        }

        wrap.appendChild(actions);

        if (openPickerMsgId === m.msgId) {
          const picker = document.createElement("div");
          picker.className = "react-picker";
          for (const ch of REACTION_CHOICES) {
            const b = document.createElement("button");
            b.className = "react-opt";
            b.textContent = ch.emoji;
            b.addEventListener("click", (ev) => {
              ev.stopPropagation();
              openPickerMsgId = null;
              handleReact(m, ch.code);
            });
            picker.appendChild(b);
          }
          const clearBtn = document.createElement("button");
          clearBtn.className = "react-opt";
          clearBtn.title = "Gỡ cảm xúc";
          clearBtn.textContent = "✕";
          clearBtn.addEventListener("click", (ev) => {
            ev.stopPropagation();
            openPickerMsgId = null;
            handleReact(m, "");
          });
          picker.appendChild(clearBtn);
          row.appendChild(picker);
        }
      }

      row.appendChild(wrap);

      // Reaction summary strip
      if (Array.isArray(m.reactions) && m.reactions.length > 0 && !m.deleted) {
        const strip = document.createElement("div");
        strip.className = "reaction-strip";
        for (const r of m.reactions) {
          const pill = document.createElement("span");
          pill.className = "reaction-pill";
          const emoji = REACTION_EMOJI_MAP.get(r.icon) || "✨";
          pill.textContent = r.count > 1 ? `${emoji} ${r.count}` : emoji;
          strip.appendChild(pill);
        }
        row.appendChild(strip);
      }

      const timeEl = document.createElement("div");
      timeEl.className = "msg-time";
      timeEl.textContent = formatTime(m.ts);
      row.appendChild(timeEl);

      frag.appendChild(row);
    }

    els.msgList.appendChild(frag);
    if (scrollToBottom) {
      els.msgArea.scrollTop = els.msgArea.scrollHeight;
    }
  }

  /**
   * Sends a reaction (or clears it when `icon === ""`) for a message.
   *
   * @param {object} msg - Target message.
   * @param {string} icon - Allowed Zalo reaction code.
   */
  async function handleReact(msg, icon) {
    if (!activeThread) return;
    try {
      const res = await apiFetch("/api/messages/reaction", {
        method: "POST",
        body: JSON.stringify({
          threadId: activeThread.threadId,
          threadType: activeThread.threadType,
          msgId: msg.msgId,
          icon,
        }),
      });
      msg.reactions = res.reactions || [];
      renderMessages(false);
    } catch (err) {
      showToast(`Thả cảm xúc lỗi: ${err.message}`);
    }
  }

  /**
   * Recalls (undoes) a message sent by the current user.
   *
   * @param {object} msg - Target own message.
   */
  async function handleUndo(msg) {
    if (!activeThread) return;
    if (!confirm("Thu hồi tin nhắn này cho mọi người?")) return;
    try {
      await apiFetch("/api/messages/undo", {
        method: "POST",
        body: JSON.stringify({
          threadId: activeThread.threadId,
          threadType: activeThread.threadType,
          msgId: msg.msgId,
        }),
      });
      msg.deleted = true;
      renderMessages(false);
    } catch (err) {
      showToast(`Thu hồi thất bại: ${err.message}`);
    }
  }

  /**
   * Opens the forward-message modal to pick up to 5 target conversations.
   *
   * @param {object} msg - Source message to forward.
   */
  function openForwardModal(msg) {
    forwardSourceMsg = msg;
    forwardSelected.clear();
    els.forwardSearch.value = "";
    renderForwardList();
    els.forwardModal.classList.remove("hidden");
    els.forwardSearch.focus();
  }

  /**
   * Renders the filtered conversation list inside the forward modal.
   */
  function renderForwardList() {
    const q = els.forwardSearch.value.trim().toLowerCase();
    els.forwardList.textContent = "";
    const filtered = conversations.filter((c) => !q || (c.name || c.threadId).toLowerCase().includes(q));

    for (const c of filtered.slice(0, 60)) {
      const key = `${c.threadType}:${c.threadId}`;
      const li = document.createElement("li");
      li.className = "forward-item";

      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.checked = forwardSelected.has(key);

      const label = document.createElement("span");
      label.textContent = (c.threadType === 1 ? "[Nhóm] " : "") + (c.name || c.threadId);

      const toggle = () => {
        if (forwardSelected.has(key)) {
          forwardSelected.delete(key);
        } else if (forwardSelected.size < MAX_FORWARD_TARGETS) {
          forwardSelected.set(key, { threadType: c.threadType, threadId: c.threadId });
        } else {
          showToast(`Chỉ chọn tối đa ${MAX_FORWARD_TARGETS} hội thoại.`);
          cb.checked = false;
          return;
        }
        cb.checked = forwardSelected.has(key);
        els.forwardCount.textContent = `Đã chọn: ${forwardSelected.size}/${MAX_FORWARD_TARGETS}`;
        els.btnConfirmForward.disabled = forwardSelected.size === 0;
      };

      cb.addEventListener("change", (ev) => {
        ev.stopPropagation();
        toggle();
      });
      li.addEventListener("click", (ev) => {
        if (ev.target !== cb) toggle();
      });
      li.append(cb, label);
      els.forwardList.appendChild(li);
    }

    els.forwardCount.textContent = `Đã chọn: ${forwardSelected.size}/${MAX_FORWARD_TARGETS}`;
    els.btnConfirmForward.disabled = forwardSelected.size === 0;
  }

  /**
   * Executes forwarding the selected source message to chosen users/groups.
   */
  async function confirmForward() {
    if (!forwardSourceMsg || !activeThread || forwardSelected.size === 0) return;
    els.btnConfirmForward.disabled = true;

    // Group targets by threadType (0 = User, 1 = Group) because zca-js forwardMessage takes one type per call
    const byType = new Map();
    for (const target of forwardSelected.values()) {
      let arr = byType.get(target.threadType);
      if (!arr) {
        arr = [];
        byType.set(target.threadType, arr);
      }
      arr.push(target.threadId);
    }

    let okCount = 0;
    try {
      for (const [dstType, ids] of byType.entries()) {
        const res = await apiFetch("/api/messages/forward", {
          method: "POST",
          body: JSON.stringify({
            sourceThreadType: activeThread.threadType,
            sourceThreadId: activeThread.threadId,
            msgId: forwardSourceMsg.msgId,
            targetThreadType: dstType,
            targetThreadIds: ids,
          }),
        });
        okCount += res.successCount || 0;
      }
      showToast(`Đã chuyển tiếp tới ${okCount} hội thoại.`);
      els.forwardModal.classList.add("hidden");
    } catch (err) {
      showToast(`Chuyển tiếp lỗi: ${err.message}`);
    } finally {
      els.btnConfirmForward.disabled = forwardSelected.size === 0;
    }
  }

  // --- @Mention autocomplete in group chats ---

  /**
   * Closes the `@mention` autocomplete popup.
   */
  function closeMentionPopup() {
    els.mentionPopup.classList.add("hidden");
    mentionCandidates = [];
    mentionTriggerStart = -1;
  }

  /**
   * Inspects the cursor position in `msgInput` and shows/updates the `@mention` popup for group chats.
   */
  function updateMentionPopup() {
    if (!activeThread || activeThread.threadType !== 1) {
      closeMentionPopup();
      return;
    }
    const text = els.msgInput.value;
    const caret = els.msgInput.selectionStart;
    const beforeCaret = text.slice(0, caret);
    const match = beforeCaret.match(/(?:^|\s)@([^\r\n@]{0,28})$/);
    if (!match) {
      closeMentionPopup();
      return;
    }

    const query = match[1].toLowerCase();
    mentionTriggerStart = caret - match[1].length - 1; // index of '@'

    const members = groupMembersCache.get(activeThread.threadId) || [];
    if (members.length === 0 && !groupMembersLoading.has(activeThread.threadId)) {
      loadGroupMembers(activeThread.threadId);
    }

    const pool = [
      { userId: "-1", displayName: "All" },
      ...members.filter((m) => m.userId !== state.account?.userId),
    ];

    mentionCandidates = pool
      .filter((m) => !query || m.displayName.toLowerCase().includes(query))
      .slice(0, 8);

    if (mentionCandidates.length === 0) {
      closeMentionPopup();
      return;
    }

    mentionIndex = Math.min(mentionIndex, mentionCandidates.length - 1);
    renderMentionPopup();
  }

  /**
   * Renders the `@mention` candidate popup rows.
   */
  function renderMentionPopup() {
    els.mentionPopup.textContent = "";
    mentionCandidates.forEach((m, idx) => {
      const div = document.createElement("div");
      div.className = `mention-item ${idx === mentionIndex ? "selected" : ""}`;
      div.textContent = m.userId === "-1" ? "@All — Báo cho cả nhóm" : `@${m.displayName}`;
      div.addEventListener("mousedown", (ev) => {
        ev.preventDefault(); // prevent textarea blur before insertion
        applyMentionSelection(m);
      });
      els.mentionPopup.appendChild(div);
    });
    els.mentionPopup.classList.remove("hidden");
  }

  /**
   * Inserts the chosen `@DisplayName ` into the textarea and tracks its UID.
   *
   * @param {{ userId: string, displayName: string }} member - Chosen group member (or All).
   */
  function applyMentionSelection(member) {
    if (mentionTriggerStart < 0) return;
    const text = els.msgInput.value;
    const caret = els.msgInput.selectionStart;
    const label = `@${member.displayName}`;
    const inserted = `${label} `;

    els.msgInput.value = text.slice(0, mentionTriggerStart) + inserted + text.slice(caret);
    const nextPos = mentionTriggerStart + inserted.length;
    els.msgInput.setSelectionRange(nextPos, nextPos);
    pendingMentions.push({ uid: member.userId, label });
    closeMentionPopup();
    els.msgInput.focus();
  }

  /**
   * Resolves exact `{ pos, uid, len }` mention offsets against the final trimmed message string.
   *
   * @param {string} cleanText - Trimmed message text to be sent.
   * @returns {Array<{ pos: number, uid: string, len: number }>}
   */
  function computeMentionsPayload(cleanText) {
    if (!activeThread || activeThread.threadType !== 1 || pendingMentions.length === 0) {
      return [];
    }
    const result = [];
    let searchFrom = 0;
    for (const pm of pendingMentions) {
      const idx = cleanText.indexOf(pm.label, searchFrom);
      if (idx !== -1) {
        result.push({ pos: idx, uid: pm.uid, len: pm.label.length });
        searchFrom = idx + pm.label.length;
      }
    }
    return result;
  }

  /**
   * Sends the current textarea content (with resolved `@mentions` and optional `quoteMsgId`).
   */
  async function handleSendText() {
    if (!activeThread || sending) return;
    const text = els.msgInput.value.trim();
    if (!text) return;

    const mentions = computeMentionsPayload(text);
    const quoteMsgId = replyTarget?.msgId || undefined;

    sending = true;
    updateComposerAvailability();
    try {
      await apiFetch("/api/messages/text", {
        method: "POST",
        body: JSON.stringify({
          threadId: activeThread.threadId,
          threadType: activeThread.threadType,
          text,
          mentions,
          quoteMsgId,
        }),
      });
      els.msgInput.value = "";
      pendingMentions = [];
      clearReply();
      closeMentionPopup();
    } catch (err) {
      showToast(`Gửi thất bại: ${err.message}`);
    } finally {
      sending = false;
      updateComposerAvailability();
      els.msgInput.focus();
    }
  }

  /**
   * Uploads a selected, pasted, or dropped file/image (with client-computed image dimensions for zca-js).
   *
   * @param {File} file - Browser File object.
   */
  async function handleSendFile(file) {
    if (!activeThread || !file || sending) return;
    if (file.size === 0) {
      showToast("Không thể gửi tệp rỗng (0 byte).");
      return;
    }
    if (file.size > MAX_FILE_BYTES) {
      showToast("Tệp vượt quá giới hạn 25 MB.");
      return;
    }

    let width = 0;
    let height = 0;
    if (file.type.startsWith("image/") && typeof createImageBitmap === "function") {
      try {
        const bmp = await createImageBitmap(file);
        width = bmp.width;
        height = bmp.height;
        bmp.close();
      } catch {
        // Non-fatal: continue without dimensions
      }
    }

    const fileName = file.name || `clipboard_${Date.now()}.png`;
    sending = true;
    updateComposerAvailability();
    showToast(`Đang gửi ${fileName}...`);
    try {
      const buf = await file.arrayBuffer();
      await apiFetch("/api/messages/attachment", {
        method: "POST",
        headers: {
          "Content-Type": "application/octet-stream",
          "X-Thread-Id": activeThread.threadId,
          "X-Thread-Type": String(activeThread.threadType),
          "X-File-Name": encodeURIComponent(fileName),
          "X-Mime-Type": file.type || "application/octet-stream",
          "X-Image-Width": String(width),
          "X-Image-Height": String(height),
        },
        body: buf,
      });
      showToast(`Đã gửi ${fileName}`);
    } catch (err) {
      showToast(`Gửi tệp thất bại: ${err.message}`);
    } finally {
      els.fileInput.value = "";
      sending = false;
      updateComposerAvailability();
    }
  }

  /**
   * Uploads up to 5 selected or dropped files sequentially so RAM stays flat.
   *
   * @param {FileList | File[]} fileList - Files chosen by user.
   */
  async function handleSendFiles(fileList) {
    const files = Array.from(fileList || []).slice(0, 5);
    if ((fileList?.length || 0) > 5) {
      showToast("Chỉ gửi tối đa 5 tệp mỗi lượt để tiết kiệm RAM.");
    }
    for (const file of files) {
      await handleSendFile(file);
    }
  }

  /**
   * Executes message content search via `/api/messages/search` and renders matching results.
   */
  async function runMessageSearch() {
    const q = els.msgSearchInput.value.trim();
    if (!q) {
      els.msgSearchResults.classList.add("hidden");
      els.msgSearchResults.textContent = "";
      return;
    }

    const searchGlobal = els.msgSearchGlobal.checked || !activeThread;
    const params = new URLSearchParams({ q, limit: "30" });
    if (!searchGlobal && activeThread) {
      params.set("threadType", String(activeThread.threadType));
      params.set("threadId", activeThread.threadId);
    }

    try {
      const data = await apiFetch(`/api/messages/search?${params.toString()}`);
      const results = data.results || [];
      els.msgSearchResults.textContent = "";
      if (results.length === 0) {
        const li = document.createElement("li");
        li.className = "msg-search-item";
        li.textContent = "Không tìm thấy tin nhắn nào khớp.";
        els.msgSearchResults.appendChild(li);
      } else {
        const frag = document.createDocumentFragment();
        for (const r of results) {
          const li = document.createElement("li");
          li.className = "msg-search-item";

          const meta = document.createElement("div");
          meta.className = "msg-search-meta";
          const who = document.createElement("span");
          who.textContent = `${r.convName}${r.senderName ? ` • ${r.senderName}` : ""}`;
          const when = document.createElement("span");
          when.textContent = formatTime(r.ts);
          meta.append(who, when);

          const body = document.createElement("div");
          body.textContent = (r.text || r.fileName || "").slice(0, 140);

          li.append(meta, body);
          li.addEventListener("click", () => {
            const conv = conversations.find((c) => c.threadId === r.threadId && c.threadType === r.threadType)
              || { threadType: r.threadType, threadId: r.threadId, name: r.convName, unreadCount: 0 };
            selectConversation(conv);
          });
          frag.appendChild(li);
        }
        els.msgSearchResults.appendChild(frag);
      }
      els.msgSearchResults.classList.remove("hidden");
    } catch (err) {
      showToast(`Lỗi tìm kiếm tin nhắn: ${err.message}`);
    }
  }

  /**
   * Establishes the authenticated local WebSocket connection with automatic reconnect.
   */
  function connectWebSocket() {
    if (!authToken) {
      els.authStatus.textContent = "Thiếu mã xác thực cục bộ. Hãy mở lại ứng dụng qua launcher.";
      return;
    }
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    ws = new WebSocket(`${proto}//${location.host}/ws`);

    ws.addEventListener("open", () => {
      ws.send(JSON.stringify({ type: "auth", token: authToken }));
    });

    ws.addEventListener("message", (ev) => {
      let frame;
      try {
        frame = JSON.parse(ev.data);
      } catch {
        return;
      }

      if (frame.event === "auth_ok" || frame.event === "state") {
        applyState(frame.data);
      } else if (frame.event === "contacts_synced") {
        loadConversations();
      } else if (frame.event === "sync_progress") {
        if (frame.data?.message) showToast(frame.data.message);
        if (frame.data?.phase === "done") {
          loadConversations();
          if (activeThread) selectConversation(activeThread);
        }
      } else if (frame.event === "message") {
        const { message, live } = frame.data;
        if (
          activeThread &&
          activeThread.threadId === message.threadId &&
          activeThread.threadType === message.threadType
        ) {
          if (!activeMessages.some((m) => m.msgId === message.msgId)) {
            activeMessages.push(message);
            if (activeMessages.length > MAX_DOM_MESSAGES) {
              activeMessages = activeMessages.slice(-MAX_DOM_MESSAGES);
            }
            renderMessages(true);
          }
          els.typingIndicator.classList.add("hidden");
          if (live && !message.isSelf) {
            apiFetch("/api/conversations/read", {
              method: "POST",
              body: JSON.stringify({ threadType: activeThread.threadType, threadId: activeThread.threadId }),
            }).catch(() => {});
          }
        } else if (live && !message.isSelf) {
          notifyDesktop(message);
        }
        loadConversations();
      } else if (frame.event === "undo") {
        const target = activeMessages.find((m) => m.msgId === frame.data.globalMsgId);
        if (target) {
          target.deleted = true;
          renderMessages(false);
        }
      } else if (frame.event === "reaction") {
        const target = activeMessages.find((m) => m.msgId === frame.data.msgId);
        if (target) {
          target.reactions = frame.data.reactions || [];
          renderMessages(false);
        }
      } else if (frame.event === "typing") {
        if (
          activeThread &&
          activeThread.threadId === frame.data.threadId &&
          activeThread.threadType === frame.data.threadType
        ) {
          els.typingIndicator.classList.remove("hidden");
          clearTimeout(typingTimer);
          typingTimer = setTimeout(() => els.typingIndicator.classList.add("hidden"), 4000);
        }
      }
    });

    ws.addEventListener("close", (ev) => {
      if (ev.code === 4001) {
        els.authStatus.textContent = "Phiên xác thực cục bộ không hợp lệ. Hãy mở lại ứng dụng.";
        return;
      }
      setTimeout(connectWebSocket, 2000);
    });
  }

  /**
   * Fires a native desktop notification when a live message arrives in the background.
   *
   * @param {object} message - Normalized message object.
   */
  function notifyDesktop(message) {
    if (document.hasFocus() || typeof Notification === "undefined") return;
    if (Notification.permission === "granted") {
      new Notification(message.senderName || "Tin nhắn Zalo mới", {
        body: message.text || "[Tệp đính kèm]",
      });
    }
  }

  /**
   * Looks up a Zalo account by phone number and renders a quick "Nhắn tin ngay" card.
   */
  async function handleFindByPhone() {
    const phone = els.phoneInput.value.trim();
    if (!phone) {
      showToast("Vui lòng nhập số điện thoại.");
      return;
    }
    els.btnSubmitPhone.disabled = true;
    els.phoneResult.classList.add("hidden");
    try {
      const { user } = await apiFetch("/api/users/find", {
        method: "POST",
        body: JSON.stringify({ phone }),
      });

      els.phoneResult.textContent = "";
      const info = document.createElement("div");
      info.className = "phone-result-info";

      const av = document.createElement("div");
      av.className = "avatar";
      renderAvatar(av, user.displayName, user.avatarUrl);

      const meta = document.createElement("div");
      const nameEl = document.createElement("div");
      nameEl.className = "conv-name";
      nameEl.textContent = user.displayName;
      const subEl = document.createElement("div");
      subEl.className = "muted-text";
      subEl.textContent = user.phone;
      meta.append(nameEl, subEl);
      info.append(av, meta);

      const btnChat = document.createElement("button");
      btnChat.className = "btn primary";
      btnChat.textContent = "Nhắn tin";
      btnChat.addEventListener("click", async () => {
        els.phoneModal.classList.add("hidden");
        await loadConversations();
        selectConversation({
          threadType: 0,
          threadId: user.userId,
          name: user.displayName,
          avatarUrl: user.avatarUrl,
          unreadCount: 0,
        });
      });

      els.phoneResult.append(info, btnChat);
      els.phoneResult.classList.remove("hidden");
    } catch (err) {
      showToast(err.message);
    } finally {
      els.btnSubmitPhone.disabled = false;
    }
  }

  // Event bindings
  els.btnFindPhone.addEventListener("click", () => {
    els.phoneInput.value = "";
    els.phoneResult.classList.add("hidden");
    els.phoneModal.classList.remove("hidden");
    els.phoneInput.focus();
  });
  els.btnClosePhone.addEventListener("click", () => els.phoneModal.classList.add("hidden"));
  els.btnSubmitPhone.addEventListener("click", handleFindByPhone);
  els.phoneInput.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter") {
      ev.preventDefault();
      handleFindByPhone();
    }
  });

  els.btnStartQr.addEventListener("click", () => {
    apiFetch("/api/auth/qr", { method: "POST" }).catch((err) => showToast(err.message));
  });
  els.btnCancelQr.addEventListener("click", () => {
    apiFetch("/api/auth/qr/cancel", { method: "POST" }).catch(() => {});
  });
  const handleReconnect = () => {
    apiFetch("/api/auth/reconnect", { method: "POST" }).catch((err) => showToast(err.message));
  };
  els.btnReconnectAuth.addEventListener("click", handleReconnect);
  els.btnReconnectBanner.addEventListener("click", handleReconnect);

  els.btnSyncMsgs.addEventListener("click", async () => {
    els.btnSyncMsgs.disabled = true;
    showToast("Đang gửi yêu cầu đồng bộ 14 ngày... Hãy xác nhận trên điện thoại Zalo.");
    try {
      const res = await apiFetch("/api/messages/sync", {
        method: "POST",
        body: JSON.stringify({ days: 14 }),
      });
      showToast(`Đã đồng bộ ${res.conversationsCount} hội thoại (${res.messagesCount} tin mới).`);
      loadConversations();
    } catch (err) {
      showToast(`Đồng bộ tin nhắn lỗi: ${err.message}`);
    } finally {
      els.btnSyncMsgs.disabled = false;
    }
  });

  els.btnSync.addEventListener("click", async () => {
    showToast("Đang đồng bộ danh bạ & nhóm...");
    try {
      const res = await apiFetch("/api/conversations/sync", { method: "POST" });
      showToast(`Đã đồng bộ ${res.friendsCount} bạn bè, ${res.groupsCount} nhóm.`);
      loadConversations();
    } catch (err) {
      showToast(`Đồng bộ lỗi: ${err.message}`);
    }
  });

  els.btnLogout.addEventListener("click", async () => {
    if (!confirm("Bạn có chắc muốn đăng xuất và xóa phiên lưu trên máy?")) return;
    try {
      await apiFetch("/api/auth/logout", { method: "POST" });
      activeThread = null;
      activeMessages = [];
      conversations = [];
    } catch (err) {
      showToast(`Đăng xuất lỗi: ${err.message}`);
    }
  });

  els.searchInput.addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(loadConversations, 180);
  });

  els.btnLoadMore.addEventListener("click", loadOlderMessages);
  els.btnCancelReply.addEventListener("click", clearReply);
  els.btnSend.addEventListener("click", handleSendText);

  els.msgInput.addEventListener("input", updateMentionPopup);
  els.msgInput.addEventListener("keydown", (ev) => {
    if (mentionCandidates.length > 0 && !els.mentionPopup.classList.contains("hidden")) {
      if (ev.key === "ArrowDown") {
        ev.preventDefault();
        mentionIndex = (mentionIndex + 1) % mentionCandidates.length;
        renderMentionPopup();
        return;
      }
      if (ev.key === "ArrowUp") {
        ev.preventDefault();
        mentionIndex = (mentionIndex - 1 + mentionCandidates.length) % mentionCandidates.length;
        renderMentionPopup();
        return;
      }
      if (ev.key === "Enter" || ev.key === "Tab") {
        ev.preventDefault();
        applyMentionSelection(mentionCandidates[mentionIndex]);
        return;
      }
      if (ev.key === "Escape") {
        ev.preventDefault();
        closeMentionPopup();
        return;
      }
    }

    if (ev.key === "Enter" && !ev.shiftKey) {
      ev.preventDefault();
      handleSendText();
    }
  });

  // Clipboard image paste (Ctrl+V)
  els.msgInput.addEventListener("paste", (ev) => {
    if (!activeThread || state.status !== "online") return;
    const items = ev.clipboardData?.items;
    if (!items) return;
    for (const item of items) {
      if (item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (file) {
          ev.preventDefault();
          handleSendFile(file);
          return;
        }
      }
    }
  });

  // Drag & Drop upload on chat area
  els.chatMain.addEventListener("dragover", (ev) => {
    if (!activeThread || state.status !== "online") return;
    ev.preventDefault();
    els.chatMain.classList.add("drag-over");
  });
  els.chatMain.addEventListener("dragleave", () => {
    els.chatMain.classList.remove("drag-over");
  });
  els.chatMain.addEventListener("drop", (ev) => {
    ev.preventDefault();
    els.chatMain.classList.remove("drag-over");
    if (ev.dataTransfer?.files?.length) {
      handleSendFiles(ev.dataTransfer.files);
    }
  });

  els.btnAttach.addEventListener("click", () => els.fileInput.click());
  els.fileInput.addEventListener("change", () => {
    if (els.fileInput.files?.length) {
      handleSendFiles(els.fileInput.files);
    }
  });

  // Message search controls (+ Ctrl+F shortcut)
  const openMsgSearch = () => {
    els.msgSearchPanel.classList.remove("hidden");
    els.msgSearchInput.focus();
  };
  const closeMsgSearch = () => {
    els.msgSearchPanel.classList.add("hidden");
    els.msgSearchResults.classList.add("hidden");
  };
  els.btnToggleMsgSearch.addEventListener("click", () => {
    if (els.msgSearchPanel.classList.contains("hidden")) openMsgSearch();
    else closeMsgSearch();
  });
  els.btnCloseMsgSearch.addEventListener("click", closeMsgSearch);
  els.msgSearchInput.addEventListener("input", () => {
    clearTimeout(msgSearchTimer);
    msgSearchTimer = setTimeout(runMessageSearch, 200);
  });
  els.msgSearchGlobal.addEventListener("change", runMessageSearch);

  // Forward modal & Lightbox controls
  els.btnCloseForward.addEventListener("click", () => els.forwardModal.classList.add("hidden"));
  els.forwardSearch.addEventListener("input", renderForwardList);
  els.btnConfirmForward.addEventListener("click", confirmForward);
  els.lightbox.addEventListener("click", () => {
    els.lightbox.classList.add("hidden");
    els.lightboxImg.removeAttribute("src");
  });

  document.addEventListener("click", () => {
    if (openPickerMsgId) {
      openPickerMsgId = null;
      renderMessages(false);
    }
  });
  document.addEventListener("keydown", (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "f" && state.account) {
      ev.preventDefault();
      openMsgSearch();
      return;
    }
    if (ev.key === "Escape") {
      els.lightbox.classList.add("hidden");
      els.forwardModal.classList.add("hidden");
      els.phoneModal.classList.add("hidden");
      closeMentionPopup();
      closeMsgSearch();
    }
  });

  if (typeof Notification !== "undefined" && Notification.permission === "default") {
    Notification.requestPermission().catch(() => {});
  }

  connectWebSocket();
})();
