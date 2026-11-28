import { api, bridgeReady, isSessionError, onVaultLocked } from "./bridge.js";
import {
  $,
  $$,
  cancelConfirm,
  confirmAction,
  copyToClipboard,
  debounce,
  formatCountdown,
  formatRelative,
  formatTimestamp,
  highlight,
  hueOf,
  icon,
  initials,
  paintStrength,
  passwordStrength,
  setHidden,
  toast,
} from "./dom.js";

const TRANSFER_KEY = "vaultNovaTransferPaths";
const CLIPBOARD_CLEAR_MS = 20000;
const STATUS_POLL_MS = 5000;
const GEN_MIN = 8;
const GEN_MAX = 64;
const GEN_SCOPES = {
  all: [true, true],
  alnum: [true, false],
  alpha: [false, false],
};

const DEFAULT_PREFS = {
  always_on_top: false,
  auto_lock_minutes: 5,
  hide_grace_minutes: 1,
  global_toggle_shortcut: "Ctrl+Shift+Q",
  launch_at_startup: false,
  global_shortcut_registered: true,
  global_shortcut_error: null,
};

const CODE_KEY_MAP = {
  Space: "Space",
  Enter: "Enter",
  Tab: "Tab",
  Backspace: "Backspace",
  Delete: "Delete",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Minus: "Minus",
  Equal: "Equal",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Backquote: "`",
  Comma: ",",
  Period: ".",
  Slash: "/",
};

const collator = new Intl.Collator("zh-Hans-CN", { numeric: true, sensitivity: "base" });

let clipboardTimer = 0;
let lastCopiedSecret = "";

const state = {
  view: "locked",
  initialized: false,
  entries: [],
  selectedKey: "",
  draftOpen: false,
  filter: "",
  baseline: "",
  busy: false,
  sessionEndsAt: 0,
  prefs: { ...DEFAULT_PREFS },
  shortcutDraft: DEFAULT_PREFS.global_toggle_shortcut,
  capturingShortcut: false,
  generator: { open: false, length: 20, scope: "all", preview: "" },
  clipboardDirty: false,
};

const refs = {
  shell: $("#shell"),
  viewLock: $("#view-lock"),
  viewVault: $("#view-vault"),

  searchInput: $("#search-input"),
  searchClear: $("#search-clear"),
  newBtn: $("#new-btn"),
  settingsBtn: $("#settings-btn"),
  lockBtn: $("#lock-btn"),
  sessionChip: $("#session-chip"),
  sessionTime: $("#session-time"),

  authForm: $("#auth-form"),
  authTitle: $("#auth-title"),
  authDesc: $("#auth-desc"),
  authMessage: $("#auth-message"),
  authSubmit: $("#auth-submit"),
  masterPassword: $("#master-password"),
  confirmPassword: $("#confirm-password"),
  confirmField: $("#confirm-field"),
  masterStrength: $("#master-strength"),
  masterReveal: $('[data-reveal="master-password"]'),
  confirmReveal: $('[data-reveal="confirm-password"]'),

  entryList: $("#entry-list"),
  listEmpty: $("#list-empty"),
  entryCount: $("#entry-count"),

  detailEmpty: $("#detail-empty"),
  entryForm: $("#entry-form"),
  detailAvatar: $("#detail-avatar"),
  detailTitle: $("#detail-title"),
  detailSub: $("#detail-sub"),
  dirtyBadge: $("#dirty-badge"),

  serviceInput: $("#service-input"),
  usernameInput: $("#username-input"),
  passwordInput: $("#password-input"),
  notesInput: $("#notes-input"),
  entryStrength: $("#entry-strength"),

  copyUsernameBtn: $("#copy-username-btn"),
  revealPasswordBtn: $("#reveal-password-btn"),
  copyPasswordBtn: $("#copy-password-btn"),
  generateBtn: $("#generate-btn"),

  generator: $("#generator"),
  genPreview: $("#generator-preview"),
  genStrength: $("#generator-strength"),
  lengthInput: $("#length-input"),
  lengthValue: $("#length-value"),
  typeSelect: $("#type-select"),
  regenerateBtn: $("#regenerate-btn"),
  applyGeneratedBtn: $("#apply-generated-btn"),

  deleteBtn: $("#delete-btn"),
  revertBtn: $("#revert-btn"),
  saveBtn: $("#save-btn"),

  settingsDialog: $("#settings-dialog"),
  settingsStatus: $("#settings-status"),
  dataStatus: $("#data-status"),
  vaultPath: $("#vault-path"),
  autoLockInput: $("#auto-lock-input"),
  hideGraceInput: $("#hide-grace-input"),
  alwaysOnTopToggle: $("#always-on-top-toggle"),
  launchAtStartupToggle: $("#launch-at-startup-toggle"),
  shortcutDisplay: $("#shortcut-display"),
  captureShortcutBtn: $("#capture-shortcut-btn"),
  saveSettingsBtn: $("#save-settings-btn"),
  exportBtn: $("#export-json-btn"),
  importBtn: $("#import-json-btn"),
};

const entryKey = (entry) => JSON.stringify([entry.service, entry.username]);

const compareEntries = (left, right) =>
  collator.compare(left.service, right.service) || collator.compare(left.username, right.username);

const selectedEntry = () =>
  state.entries.find((entry) => entryKey(entry) === state.selectedKey) || null;

function formSnapshot() {
  return JSON.stringify({
    service: refs.serviceInput.value,
    username: refs.usernameInput.value,
    password: refs.passwordInput.value,
    notes: refs.notesInput.value,
  });
}

function isDirty() {
  return formSnapshot() !== state.baseline;
}

function filteredEntries(terms) {
  if (!terms.length) return state.entries;
  return state.entries.filter((entry) => {
    const haystack = `${entry.service} ${entry.username} ${entry.notes || ""}`.toLowerCase();
    return terms.every((term) => haystack.includes(term));
  });
}

function searchTerms() {
  return state.filter.trim().toLowerCase().split(/\s+/).filter(Boolean);
}

function clampInteger(raw, min, max) {
  const value = Number.parseInt(raw, 10);
  if (!Number.isFinite(value) || value < min || value > max) return null;
  return value;
}

function setRevealButton(button, revealed) {
  if (!button) return;
  button.innerHTML = icon(revealed ? "eye-off" : "eye");
  const label = revealed ? "隐藏密码" : "显示密码";
  button.setAttribute("aria-label", label);
  button.title = label;
}

function resetReveal(input, button) {
  if (input) input.type = "password";
  setRevealButton(button, false);
}

function clearInvalidMarks() {
  [refs.serviceInput, refs.usernameInput, refs.passwordInput].forEach((input) => {
    input.classList.remove("is-invalid");
  });
}

function touchSession() {
  if (state.view !== "vault") return;
  const minutes = state.prefs.auto_lock_minutes || DEFAULT_PREFS.auto_lock_minutes;
  state.sessionEndsAt = Date.now() + minutes * 60 * 1000;
  renderSession();
}

function applyAuthMode() {
  const creating = !state.initialized;
  refs.authForm.classList.remove("is-pending");
  refs.authTitle.textContent = creating ? "创建保险库" : "解锁保险库";
  refs.authDesc.textContent = creating ? "设置主密码，丢失无法找回" : "输入主密码以继续";
  refs.authSubmit.textContent = creating ? "创建并解锁" : "解锁";
  setHidden(refs.confirmField, !creating);
  setHidden(refs.masterStrength, !creating);
}

function setAuthMessage(text, tone = "error") {
  setHidden(refs.authMessage, !text);
  refs.authMessage.textContent = text || "";
  refs.authMessage.className = `form-error${tone === "info" ? " is-info" : ""}`;
}

function shakeAuth() {
  refs.authForm.classList.remove("is-error");
  void refs.authForm.offsetWidth;
  refs.authForm.classList.add("is-error");
}

function setAuthBusy(busy) {
  state.busy = busy;
  refs.authSubmit.disabled = busy;
  if (busy) {
    refs.authSubmit.textContent = state.initialized ? "解锁中…" : "创建中…";
  } else {
    refs.authSubmit.textContent = state.initialized ? "解锁" : "创建并解锁";
  }
}

function focusMasterInput() {
  if (state.view !== "locked") return;
  const active = document.activeElement;
  if (active && active.tagName === "INPUT") return;
  refs.masterPassword.focus({ preventScroll: true });
}

function showLockedView() {
  state.view = "locked";
  refs.shell.classList.add("is-locked");
  setHidden(refs.viewLock, false);
  setHidden(refs.viewVault, true);

  applyAuthMode();
  setAuthMessage("");
  setAuthBusy(false);
  refs.masterPassword.value = "";
  refs.confirmPassword.value = "";
  resetReveal(refs.masterPassword, refs.masterReveal);
  resetReveal(refs.confirmPassword, refs.confirmReveal);
  paintStrength(refs.masterStrength, passwordStrength(""));
  cancelConfirm();
  if (refs.settingsDialog?.open) refs.settingsDialog.close();
  requestAnimationFrame(focusMasterInput);
}

function showVaultView() {
  state.view = "vault";
  refs.shell.classList.remove("is-locked");
  setHidden(refs.viewLock, true);
  setHidden(refs.viewVault, false);
}

function renderSession() {
  if (!state.sessionEndsAt) {
    refs.sessionTime.textContent = "--:--";
    refs.sessionChip.classList.remove("is-warning");
    return;
  }
  const remaining = Math.max(0, Math.round((state.sessionEndsAt - Date.now()) / 1000));
  refs.sessionTime.textContent = formatCountdown(remaining);
  refs.sessionChip.classList.toggle("is-warning", remaining <= 60);
  refs.sessionChip.title = `会话剩余 ${formatCountdown(remaining)}`;
}

function renderList() {
  const terms = searchTerms();
  const list = filteredEntries(terms);

  refs.entryList.replaceChildren();
  refs.entryCount.textContent = String(list.length);
  setHidden(refs.searchClear, !state.filter);
  setHidden(refs.entryList, list.length === 0);
  setHidden(refs.listEmpty, list.length > 0);

  if (!list.length) {
    refs.listEmpty.replaceChildren(...buildListEmptyState());
    return;
  }

  const fragment = document.createDocumentFragment();
  list.forEach((entry) => fragment.append(buildEntryRow(entry, terms)));
  refs.entryList.append(fragment);
}

function buildListEmptyState() {
  const nodes = [];
  const title = document.createElement("strong");
  const detail = document.createElement("span");

  if (!state.entries.length) {
    title.textContent = "暂无条目";
    detail.textContent = "新建第一条账号记录";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "btn btn-primary btn-sm";
    button.innerHTML = `${icon("plus")}<span>新建条目</span>`;
    button.addEventListener("click", () => startNewEntry());
    nodes.push(title, detail, button);
  } else {
    title.textContent = `未找到「${state.filter.trim()}」`;
    detail.textContent = "尝试其他关键词";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "btn btn-ghost btn-sm";
    button.textContent = "清除搜索";
    button.addEventListener("click", clearSearch);
    nodes.push(title, detail, button);
  }

  return nodes;
}

function buildEntryRow(entry, terms) {
  const key = entryKey(entry);
  const row = document.createElement("li");
  row.className = "entry";
  row.dataset.key = key;

  const main = document.createElement("button");
  main.type = "button";
  main.className = "entry-main";
  main.setAttribute("aria-current", key === state.selectedKey ? "true" : "false");

  const avatar = document.createElement("span");
  avatar.className = "avatar";
  avatar.style.setProperty("--avatar-hue", String(hueOf(entry.service)));
  avatar.textContent = initials(entry.service);

  const text = document.createElement("span");
  text.className = "entry-text";

  const service = document.createElement("span");
  service.className = "entry-service";
  service.append(highlight(entry.service, terms));

  const username = document.createElement("span");
  username.className = "entry-user";
  username.append(highlight(entry.username, terms));

  text.append(service, username);
  main.append(avatar, text);
  main.addEventListener("click", () => selectEntry(key));

  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "icon-btn entry-copy";
  copy.title = "复制密码";
  copy.setAttribute("aria-label", `复制 ${entry.service} 的密码`);
  copy.innerHTML = icon("copy");
  copy.addEventListener("click", (event) => {
    event.stopPropagation();
    copyPassword(entry.password);
  });

  row.append(main, copy);
  return row;
}

function renderDetail() {
  const editing = Boolean(state.selectedKey) || state.draftOpen;
  setHidden(refs.detailEmpty, editing);
  setHidden(refs.entryForm, !editing);
  if (!editing) return;

  updateDetailHeader();
  updateDirtyState();
}

function updateDetailHeader() {
  const service = refs.serviceInput.value.trim();
  const entry = selectedEntry();
  const title = service || (entry ? entry.service : "新建条目");
  const avatarText = service ? initials(service) : entry ? initials(entry.service) : "+";

  refs.detailTitle.textContent = title;
  refs.detailAvatar.style.setProperty("--avatar-hue", String(hueOf(title || "nova")));
  refs.detailAvatar.textContent = avatarText;

  if (entry) {
    refs.detailSub.textContent = formatRelative(entry.updated_at);
    refs.detailSub.title = formatTimestamp(entry.updated_at);
  } else {
    refs.detailSub.textContent = "未保存";
    refs.detailSub.title = "";
  }
}

function updateDirtyState() {
  const dirty = isDirty();
  setHidden(refs.dirtyBadge, !dirty);
  refs.deleteBtn.disabled = state.busy || !selectedEntry();
  refs.revertBtn.disabled = state.busy || !dirty;
}

function updateEntryStrength() {
  paintStrength(refs.entryStrength, passwordStrength(refs.passwordInput.value));
}

function render() {
  renderList();
  renderDetail();
  renderSession();
}

async function refreshStatus() {
  const status = await api.status();
  state.initialized = Boolean(status.initialized);
  state.sessionEndsAt = status.unlocked
    ? Date.now() + Math.max(0, status.expires_in_seconds || 0) * 1000
    : 0;
  if (status.vault_path) refs.vaultPath.textContent = status.vault_path;
  renderSession();
  return status;
}

async function clearSensitiveClipboard({ force = false } = {}) {
  clearTimeout(clipboardTimer);
  clipboardTimer = 0;
  if (!state.clipboardDirty) return;

  const expected = lastCopiedSecret;
  state.clipboardDirty = false;
  lastCopiedSecret = "";

  if (!force && expected && document.hasFocus() && navigator.clipboard?.readText) {
    try {
      const current = await navigator.clipboard.readText();
      if (current && current !== expected) {
        return;
      }
    } catch {
      // Proceed to clear when clipboard read is unavailable.
    }
  }

  await api.clearClipboard().catch(() => {});
  await copyToClipboard("");
}

function scheduleClipboardClear() {
  clearTimeout(clipboardTimer);
  clipboardTimer = setTimeout(() => {
    void clearSensitiveClipboard();
  }, CLIPBOARD_CLEAR_MS);
}

function clearGeneratorState() {
  state.generator.preview = "";
  refs.genPreview.textContent = "—";
  paintStrength(refs.genStrength, passwordStrength(""));
  closeGenerator();
}

async function lockToAuth(message = "") {
  await clearSensitiveClipboard({ force: true });
  state.entries = [];
  state.selectedKey = "";
  state.draftOpen = false;
  state.filter = "";
  state.sessionEndsAt = 0;
  state.busy = false;
  refs.searchInput.value = "";
  clearFormFields();
  render();
  showLockedView();
  if (message) setAuthMessage(message, "info");
}

async function lockVault() {
  await clearSensitiveClipboard({ force: true });
  try {
    await api.lock();
  } catch {
    // View still locks locally even if backend was already locked.
  }
  await lockToAuth();
  toast("保险库已锁定");
}

async function refreshEntries({ keepSelection = true } = {}) {
  const data = await api.list();
  state.entries = (data.entries || []).slice().sort(compareEntries);
  touchSession();

  if (
    keepSelection &&
    state.selectedKey &&
    !state.entries.some((entry) => entryKey(entry) === state.selectedKey)
  ) {
    state.selectedKey = "";
    state.draftOpen = false;
    clearFormFields();
  }

  render();
}

function fillForm(entry) {
  refs.serviceInput.value = entry.service;
  refs.usernameInput.value = entry.username;
  refs.passwordInput.value = entry.password;
  refs.notesInput.value = entry.notes || "";
  clearGeneratorState();
  resetReveal(refs.passwordInput, refs.revealPasswordBtn);
  clearInvalidMarks();
  state.baseline = formSnapshot();
  updateEntryStrength();
  updateDetailHeader();
  updateDirtyState();
}

function clearFormFields() {
  refs.serviceInput.value = "";
  refs.usernameInput.value = "";
  refs.passwordInput.value = "";
  refs.notesInput.value = "";
  clearGeneratorState();
  resetReveal(refs.passwordInput, refs.revealPasswordBtn);
  clearInvalidMarks();
  state.baseline = formSnapshot();
  updateEntryStrength();
  updateDetailHeader();
  updateDirtyState();
}

async function selectEntry(key, { force = false } = {}) {
  const entry = state.entries.find((item) => entryKey(item) === key);
  if (!entry) return;

  const same = key === state.selectedKey && !state.draftOpen;
  if (same) {
    if (isDirty()) return;
    fillForm(entry);
    render();
    return;
  }

  if (!force && isDirty()) {
    const proceed = await confirmAction({
      title: "放弃未保存的修改？",
      message: "当前修改尚未保存，切换将丢失改动。",
      confirmLabel: "放弃修改",
      danger: true,
    });
    if (!proceed) return;
  }

  state.selectedKey = key;
  state.draftOpen = false;
  fillForm(entry);
  render();

  const focusTarget = refs.entryList.querySelector(
    `.entry[data-key="${CSS.escape(key)}"] .entry-main`,
  );
  focusTarget?.focus({ preventScroll: true });
}

async function startNewEntry({ focus = true } = {}) {
  if (state.view !== "vault") return;

  if (isDirty()) {
    const proceed = await confirmAction({
      title: "放弃未保存的修改？",
      message: "当前修改尚未保存，新建将丢失改动。",
      confirmLabel: "放弃修改",
      danger: true,
    });
    if (!proceed) return;
  }

  state.selectedKey = "";
  state.draftOpen = true;
  clearFormFields();
  render();
  if (focus) refs.serviceInput.focus();
}

function setVaultBusy(busy) {
  state.busy = busy;
  [refs.saveBtn, refs.generateBtn, refs.newBtn].forEach((button) => {
    button.disabled = busy;
  });
  updateDirtyState();
}

function handleVaultError(error) {
  toast(error.message, "error");
  if (isSessionError(error)) {
    void lockToAuth("会话已过期，请重新解锁");
  }
}

async function saveEntry(event) {
  event?.preventDefault?.();
  if (state.busy) return;
  if (!state.selectedKey && !state.draftOpen) return;

  clearInvalidMarks();
  const payload = {
    service: refs.serviceInput.value.trim(),
    username: refs.usernameInput.value.trim(),
    password: refs.passwordInput.value,
    notes: refs.notesInput.value.trim() || null,
  };

  const missing = [];
  if (!payload.service) missing.push(refs.serviceInput);
  if (!payload.username) missing.push(refs.usernameInput);
  if (!payload.password) missing.push(refs.passwordInput);

  if (missing.length) {
    missing.forEach((input) => input.classList.add("is-invalid"));
    missing[0].focus();
    toast("请填写服务名、用户名与密码", "warn");
    return;
  }

  const nextKey = entryKey(payload);
  const current = selectedEntry();
  if (current && state.selectedKey !== nextKey) {
    payload.original_service = current.service;
    payload.original_username = current.username;
  }

  const collides =
    nextKey !== state.selectedKey && state.entries.some((entry) => entryKey(entry) === nextKey);
  if (collides) {
    const proceed = await confirmAction({
      title: "覆盖已有条目？",
      message: `已存在「${payload.service} · ${payload.username}」，继续保存将覆盖原记录。`,
      confirmLabel: "覆盖",
      danger: true,
    });
    if (!proceed) return;
  }

  setVaultBusy(true);
  try {
    await api.upsert(payload);
    state.selectedKey = nextKey;
    state.draftOpen = false;
    await refreshEntries({ keepSelection: false });
    fillForm(selectedEntry() || payload);
    render();
    toast("条目已保存");
  } catch (error) {
    handleVaultError(error);
  } finally {
    setVaultBusy(false);
  }
}

async function deleteEntry() {
  const entry = selectedEntry();
  if (!entry || state.busy) return;

  const proceed = await confirmAction({
    title: "删除这个条目？",
    message: `${entry.service} · ${entry.username}，删除后无法恢复。`,
    confirmLabel: "删除",
    danger: true,
  });
  if (!proceed) return;

  const index = state.entries.findIndex((item) => entryKey(item) === entryKey(entry));
  setVaultBusy(true);
  try {
    await api.remove({ service: entry.service, username: entry.username });
    state.selectedKey = "";
    state.draftOpen = false;
    await refreshEntries({ keepSelection: false });
    const next = state.entries[Math.min(index, state.entries.length - 1)];
    if (next) {
      await selectEntry(entryKey(next), { force: true });
    } else {
      clearFormFields();
      render();
    }
    toast("条目已删除");
  } catch (error) {
    handleVaultError(error);
  } finally {
    setVaultBusy(false);
  }
}

function revertEntry() {
  const entry = selectedEntry();
  if (entry) {
    fillForm(entry);
    render();
    toast("已撤销修改");
    return;
  }
  clearFormFields();
  render();
  toast("已清空内容");
}

async function copyValue(text, label, { sensitive = false } = {}) {
  if (!text) {
    toast(`没有可复制的${label}`, "warn");
    return;
  }
  const copied = await copyToClipboard(text);
  if (!copied) {
    toast("复制失败，请检查剪贴板权限", "error");
    return;
  }
  if (sensitive) {
    state.clipboardDirty = true;
    lastCopiedSecret = text;
    void api.markClipboardSensitive().catch(() => {});
    scheduleClipboardClear();
    toast(`${label}已复制 · ${CLIPBOARD_CLEAR_MS / 1000} 秒后清除`);
  } else {
    toast(`${label}已复制`);
  }
}

const copyPassword = (password) => copyValue(password, "密码", { sensitive: true });

function syncGeneratorControls() {
  const { length, scope } = state.generator;
  refs.lengthInput.value = String(length);
  refs.lengthValue.textContent = String(length);
  const ratio = ((length - GEN_MIN) / (GEN_MAX - GEN_MIN)) * 100;
  refs.lengthInput.style.setProperty("--fill", `${ratio}%`);
  $$("button", refs.typeSelect).forEach((button) => {
    button.setAttribute("aria-pressed", String(button.dataset.scope === scope));
  });
}

function openGenerator() {
  state.generator.open = true;
  setHidden(refs.generator, false);
  refs.generateBtn.textContent = "收起";
  syncGeneratorControls();
  void regeneratePreview();
}

function closeGenerator() {
  if (!state.generator.open) return;
  state.generator.open = false;
  setHidden(refs.generator, true);
  refs.generateBtn.textContent = "生成";
}

async function regeneratePreview() {
  const [numbers, symbols] = GEN_SCOPES[state.generator.scope] || GEN_SCOPES.all;
  try {
    const data = await api.generate(state.generator.length, numbers, symbols);
    touchSession();
    state.generator.preview = data.password;
    refs.genPreview.textContent = data.password;
    paintStrength(refs.genStrength, passwordStrength(data.password));
  } catch (error) {
    handleVaultError(error);
  }
}

const regenerateSoon = debounce(regeneratePreview, 90);

function applyGenerated() {
  if (!state.generator.preview) return;
  refs.passwordInput.value = state.generator.preview;
  refs.passwordInput.type = "text";
  setRevealButton(refs.revealPasswordBtn, true);
  updateEntryStrength();
  updateDirtyState();
  closeGenerator();
  toast("已填入生成的密码");
}

function setSettingsStatus(text, tone = "error") {
  setHidden(refs.settingsStatus, !text);
  refs.settingsStatus.textContent = text || "";
  refs.settingsStatus.className = `form-error${tone === "info" ? " is-info" : ""}`;
}

function setDataStatus(text, tone = "info") {
  setHidden(refs.dataStatus, !text);
  refs.dataStatus.textContent = text || "";
  refs.dataStatus.className = `setting-status${tone === "ok" ? " is-ok" : tone === "error" ? " is-error" : ""}`;
}

function renderShortcut(shortcut = state.shortcutDraft) {
  const parts = (shortcut || "")
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean);
  refs.shortcutDisplay.replaceChildren(
    ...parts.map((part) => {
      const key = document.createElement("kbd");
      key.textContent = part;
      return key;
    }),
  );
}

function renderPreferences() {
  refs.autoLockInput.value = String(state.prefs.auto_lock_minutes ?? 5);
  refs.hideGraceInput.value = String(state.prefs.hide_grace_minutes ?? 1);
  refs.alwaysOnTopToggle.checked = Boolean(state.prefs.always_on_top);
  refs.launchAtStartupToggle.checked = Boolean(state.prefs.launch_at_startup);
  state.shortcutDraft = state.prefs.global_toggle_shortcut || DEFAULT_PREFS.global_toggle_shortcut;
  renderShortcut(state.shortcutDraft);
}

async function refreshPreferences() {
  try {
    const prefs = await api.preferences();
    state.prefs = { ...state.prefs, ...prefs };
  } catch {
    // Keep last known preferences if query fails.
  }
  renderPreferences();
}

async function openSettings() {
  if (state.view !== "vault" || refs.settingsDialog.open) return;
  setSettingsStatus("");
  setDataStatus("");
  state.capturingShortcut = false;
  refs.captureShortcutBtn.textContent = "录制";
  await refreshPreferences();
  if (state.prefs.global_shortcut_registered === false && state.prefs.global_shortcut_error) {
    setSettingsStatus(state.prefs.global_shortcut_error);
  }
  refs.settingsDialog.showModal();
  refs.settingsDialog.focus();
}

function closeSettings() {
  state.capturingShortcut = false;
  refs.captureShortcutBtn.textContent = "录制";
  state.shortcutDraft = state.prefs.global_toggle_shortcut || DEFAULT_PREFS.global_toggle_shortcut;
  renderShortcut(state.shortcutDraft);
  refs.settingsDialog.close();
}

function normalizeShortcutKey(event) {
  const { code, key } = event;
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  if (CODE_KEY_MAP[code]) return CODE_KEY_MAP[code];
  if (key && key.length === 1 && !/\s/.test(key)) return key.toUpperCase();
  return "";
}

function shortcutFromEvent(event) {
  if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return "";
  const parts = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  if (!parts.length) return "";
  const mainKey = normalizeShortcutKey(event);
  if (!mainKey) return "";
  return [...parts, mainKey].join("+");
}

function startShortcutCapture() {
  state.capturingShortcut = true;
  refs.captureShortcutBtn.textContent = "等待按键…";
  setSettingsStatus("按下组合键（如 Ctrl+Alt+V），按 Esc 取消", "info");
}

function finishShortcutCapture(shortcut) {
  state.capturingShortcut = false;
  refs.captureShortcutBtn.textContent = "录制";
  state.shortcutDraft = shortcut;
  renderShortcut(shortcut);
  setSettingsStatus(`已录制 ${shortcut}，保存后生效`, "info");
}

async function saveSettings() {
  setSettingsStatus("");

  const autoLock = clampInteger(refs.autoLockInput.value, 1, 120);
  const hideGrace = clampInteger(refs.hideGraceInput.value, 0, 120);
  const shortcut = (state.shortcutDraft || "").trim();

  if (autoLock === null) return setSettingsStatus("自动锁定需在 1 到 120 分钟之间");
  if (hideGrace === null) return setSettingsStatus("免登录时间需在 0 到 120 分钟之间");
  if (hideGrace > autoLock) return setSettingsStatus("免登录时间不能超过自动锁定时间");
  if (!shortcut) return setSettingsStatus("全局快捷键不能为空");

  refs.saveSettingsBtn.disabled = true;
  try {
    const prefs = await api.savePreferences({
      always_on_top: refs.alwaysOnTopToggle.checked,
      auto_lock_minutes: autoLock,
      hide_grace_minutes: hideGrace,
      global_toggle_shortcut: shortcut,
      launch_at_startup: refs.launchAtStartupToggle.checked,
    });
    state.prefs = { ...state.prefs, ...prefs };
    renderPreferences();
    closeSettings();
    if (prefs.global_shortcut_registered === false && prefs.global_shortcut_error) {
      toast(prefs.global_shortcut_error, "warn");
    } else {
      toast("设置已保存");
    }
    await refreshStatus();
  } catch (error) {
    setSettingsStatus(error.message);
  } finally {
    refs.saveSettingsBtn.disabled = false;
  }
}

function readTransferPaths() {
  try {
    return JSON.parse(localStorage.getItem(TRANSFER_KEY) || "{}") || {};
  } catch {
    return {};
  }
}

function writeTransferPath(kind, path) {
  if (!path) return;
  const paths = readTransferPaths();
  paths[kind] = path;
  try {
    localStorage.setItem(TRANSFER_KEY, JSON.stringify(paths));
  } catch {
    // Ignore storage quota errors.
  }
}

async function exportVault() {
  let path = "";
  try {
    path = await api.pickExportPath(readTransferPaths().export || "");
  } catch (error) {
    setDataStatus(error.message, "error");
    return;
  }
  if (!path) return;

  try {
    const result = await api.exportVault(path);
    touchSession();
    writeTransferPath("export", result.file_path || path);
    setDataStatus(`已导出 ${result.entries} 条到 ${result.file_path}`, "ok");
  } catch (error) {
    if (isSessionError(error)) {
      handleVaultError(error);
      return;
    }
    setDataStatus(error.message, "error");
  }
}

async function importVault() {
  let path = "";
  try {
    path = await api.pickImportPath(readTransferPaths().import || "");
  } catch (error) {
    setDataStatus(error.message, "error");
    return;
  }
  if (!path) return;

  const proceed = await confirmAction({
    title: "覆盖当前保险库？",
    message: "导入将覆盖全部现有条目，无法撤销。",
    confirmLabel: "覆盖导入",
    danger: true,
  });
  if (!proceed) return;

  try {
    const result = await api.importVault(path);
    writeTransferPath("import", result.file_path || path);
    state.selectedKey = "";
    state.draftOpen = false;
    await refreshEntries({ keepSelection: false });
    clearFormFields();
    render();
    setDataStatus(`已导入 ${result.entries} 条`, "ok");
    toast("导入完成");
  } catch (error) {
    if (isSessionError(error)) {
      handleVaultError(error);
      return;
    }
    setDataStatus(error.message, "error");
  }
}

async function submitAuth(event) {
  event?.preventDefault?.();
  if (state.busy) return;

  const password = refs.masterPassword.value;
  const creating = !state.initialized;

  setAuthMessage("");
  if (!password) {
    setAuthMessage("请输入主密码");
    shakeAuth();
    refs.masterPassword.focus();
    return;
  }

  if (creating) {
    if (password.length < 8) {
      setAuthMessage("主密码至少 8 个字符");
      shakeAuth();
      refs.masterPassword.focus();
      return;
    }
    if (password !== refs.confirmPassword.value) {
      setAuthMessage("两次输入的主密码不一致");
      shakeAuth();
      refs.confirmPassword.focus();
      return;
    }
  }

  setAuthBusy(true);
  try {
    if (creating) {
      await api.setup(password, refs.confirmPassword.value);
      state.initialized = true;
    } else {
      await api.unlock(password);
    }
    await enterVault();
  } catch (error) {
    setAuthMessage(error.message);
    shakeAuth();
    refs.masterPassword.select();
  } finally {
    setAuthBusy(false);
  }
}

async function enterVault({ announce = true } = {}) {
  showVaultView();
  state.selectedKey = "";
  state.draftOpen = false;
  clearFormFields();
  await Promise.all([refreshPreferences(), refreshStatus()]);
  await refreshEntries({ keepSelection: false });
  if (announce) toast("保险库已解锁");
}

function focusSearch() {
  refs.searchInput.focus();
  refs.searchInput.select();
}

function clearSearch() {
  state.filter = "";
  refs.searchInput.value = "";
  renderList();
}

function bindEvents() {
  refs.authForm.addEventListener("submit", submitAuth);
  refs.masterPassword.addEventListener("input", () => {
    if (state.initialized) return;
    paintStrength(refs.masterStrength, passwordStrength(refs.masterPassword.value));
  });

  $$("[data-reveal]").forEach((button) => {
    const input = document.getElementById(button.dataset.reveal);
    setRevealButton(button, false);
    button.addEventListener("click", () => {
      const revealed = input.type === "password";
      input.type = revealed ? "text" : "password";
      setRevealButton(button, revealed);
      input.focus();
    });
  });

  refs.searchInput.addEventListener("input", () => {
    state.filter = refs.searchInput.value;
    renderList();
  });
  refs.searchInput.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      refs.entryList.querySelector(".entry-main")?.focus();
    }
    if (event.key === "Enter") {
      refs.entryList.querySelector(".entry-main")?.click();
    }
    if (event.key === "Escape") {
      clearSearch();
    }
  });
  refs.searchClear.addEventListener("click", () => {
    clearSearch();
    focusSearch();
  });

  refs.entryList.addEventListener("keydown", (event) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    const buttons = $$(".entry-main", refs.entryList);
    if (!buttons.length) return;
    const index = buttons.indexOf(document.activeElement);
    let next = index;
    if (event.key === "ArrowDown") next = index < 0 ? 0 : Math.min(buttons.length - 1, index + 1);
    if (event.key === "ArrowUp") next = index < 0 ? buttons.length - 1 : Math.max(0, index - 1);
    if (event.key === "Home") next = 0;
    if (event.key === "End") next = buttons.length - 1;
    event.preventDefault();
    buttons[next]?.focus();
  });

  refs.entryForm.addEventListener("submit", saveEntry);

  [refs.serviceInput, refs.usernameInput, refs.notesInput].forEach((input) => {
    input.addEventListener("input", () => {
      input.classList.remove("is-invalid");
      updateDetailHeader();
      updateDirtyState();
    });
  });

  refs.passwordInput.addEventListener("input", () => {
    refs.passwordInput.classList.remove("is-invalid");
    updateEntryStrength();
    updateDirtyState();
  });

  refs.revealPasswordBtn.addEventListener("click", () => {
    const revealed = refs.passwordInput.type === "password";
    refs.passwordInput.type = revealed ? "text" : "password";
    setRevealButton(refs.revealPasswordBtn, revealed);
  });

  refs.copyUsernameBtn.addEventListener("click", () =>
    copyValue(refs.usernameInput.value.trim(), "用户名"),
  );
  refs.copyPasswordBtn.addEventListener("click", () => copyPassword(refs.passwordInput.value));

  refs.generateBtn.addEventListener("click", () => {
    if (state.generator.open) closeGenerator();
    else openGenerator();
  });

  refs.lengthInput.addEventListener("input", () => {
    state.generator.length = clampInteger(refs.lengthInput.value, GEN_MIN, GEN_MAX) ?? 20;
    syncGeneratorControls();
    regenerateSoon();
  });

  refs.typeSelect.addEventListener("click", (event) => {
    const button = event.target.closest("button[data-scope]");
    if (!button) return;
    state.generator.scope = button.dataset.scope;
    syncGeneratorControls();
    void regeneratePreview();
  });

  refs.regenerateBtn.addEventListener("click", () => void regeneratePreview());
  refs.applyGeneratedBtn.addEventListener("click", applyGenerated);

  refs.newBtn.addEventListener("click", () => void startNewEntry());
  refs.deleteBtn.addEventListener("click", () => void deleteEntry());
  refs.revertBtn.addEventListener("click", revertEntry);
  refs.lockBtn.addEventListener("click", () => void lockVault());
  refs.settingsBtn.addEventListener("click", () => void openSettings());

  $$("[data-close-dialog]").forEach((button) => {
    button.addEventListener("click", () => closeSettings());
  });
  refs.settingsDialog.addEventListener("close", () => {
    state.capturingShortcut = false;
    refs.captureShortcutBtn.textContent = "录制";
    state.shortcutDraft = state.prefs.global_toggle_shortcut || DEFAULT_PREFS.global_toggle_shortcut;
    renderShortcut(state.shortcutDraft);
  });
  refs.settingsDialog.addEventListener("click", (event) => {
    if (event.target === refs.settingsDialog && !state.capturingShortcut) {
      closeSettings();
    }
  });

  refs.captureShortcutBtn.addEventListener("click", () => {
    if (state.capturingShortcut) {
      state.capturingShortcut = false;
      refs.captureShortcutBtn.textContent = "录制";
      setSettingsStatus("");
      return;
    }
    startShortcutCapture();
  });

  refs.saveSettingsBtn.addEventListener("click", () => void saveSettings());
  refs.exportBtn.addEventListener("click", () => void exportVault());
  refs.importBtn.addEventListener("click", () => void importVault());

  document.addEventListener("keydown", (event) => {
    if (state.capturingShortcut && refs.settingsDialog.open) {
      event.preventDefault();
      if (event.key === "Escape") {
        state.capturingShortcut = false;
        refs.captureShortcutBtn.textContent = "录制";
        setSettingsStatus("已取消录制", "info");
        return;
      }
      const shortcut = shortcutFromEvent(event);
      if (shortcut) finishShortcutCapture(shortcut);
      return;
    }

    if (refs.settingsDialog.open) return;

    if (event.key === "Escape" && state.view === "vault" && state.generator.open) {
      event.preventDefault();
      closeGenerator();
      return;
    }

    const modifier = event.ctrlKey || event.metaKey;
    if (modifier && !event.altKey && state.view === "vault") {
      const key = event.key.toLowerCase();
      if (key === "k") {
        event.preventDefault();
        focusSearch();
      } else if (key === "n") {
        event.preventDefault();
        void startNewEntry();
      } else if (key === "s") {
        event.preventDefault();
        void saveEntry();
      } else if (key === "l") {
        event.preventDefault();
        void lockVault();
      } else if (event.key === ",") {
        event.preventDefault();
        void openSettings();
      }
    }
  });

  window.addEventListener("focus", async () => {
    if (state.view === "locked") focusMasterInput();
    try {
      const status = await refreshStatus();
      if (!status.unlocked && state.view === "vault") {
        await lockToAuth("会话已过期，请重新解锁");
      }
    } catch {
      // Ignore transient IPC errors on refocus.
    }
  });

  window.addEventListener("beforeunload", () => {
    void clearSensitiveClipboard({ force: true });
  });
}

function renderBridgeFailure() {
  const main = document.createElement("main");
  main.className = "bridge-error";
  const box = document.createElement("div");
  const title = document.createElement("h1");
  title.textContent = "Vault Nova 需要桌面端环境";
  const desc = document.createElement("p");
  desc.textContent = "请通过 Vault Nova 桌面客户端启动。";
  box.append(title, desc);
  main.append(box);
  document.body.replaceChildren(main);
}

function startPolling() {
  setInterval(async () => {
    if (state.view !== "vault") return;
    try {
      const status = await refreshStatus();
      if (!status.unlocked) await lockToAuth("会话已过期，请重新解锁");
    } catch {
      // Retry on the next interval.
    }
  }, STATUS_POLL_MS);

  setInterval(() => {
    if (state.view !== "vault" || !state.sessionEndsAt) return;
    renderSession();
    if (Date.now() >= state.sessionEndsAt) {
      void lockToAuth("会话已过期，请重新解锁");
    }
  }, 1000);
}

async function init() {
  bindEvents();
  renderPreferences();
  paintStrength(refs.masterStrength, passwordStrength(""));
  paintStrength(refs.entryStrength, passwordStrength(""));
  paintStrength(refs.genStrength, passwordStrength(""));

  void onVaultLocked((reason) => {
    if (state.view !== "vault") return;
    const message = reason === "grace" ? "隐藏宽限已超时，请重新解锁" : "";
    void lockToAuth(message);
  });

  try {
    const status = await refreshStatus();
    if (status.unlocked) {
      await enterVault({ announce: false });
    } else {
      showLockedView();
    }
  } catch (error) {
    showLockedView();
    setAuthMessage(error.message);
  }

  startPolling();
}

if (!bridgeReady) {
  renderBridgeFailure();
} else {
  init();
}
