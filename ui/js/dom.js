/**
 * View utilities: DOM access, icons, toasts, dialogs, clipboard, formatting.
 * No application state lives here.
 */

export const $ = (selector, root = document) => root.querySelector(selector);
export const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

export function icon(name) {
  return `<svg class="icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;
}

export function setHidden(node, hidden) {
  if (node) node.hidden = Boolean(hidden);
}

export function debounce(fn, wait = 120) {
  let timer = 0;
  return (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), wait);
  };
}

/* Text & identity -------------------------------------------------------- */

export function initials(text) {
  const value = (text || "").trim();
  if (!value) return "?";
  const chars = Array.from(value);
  if (/[\u3400-\u9fff]/.test(chars[0])) return chars[0];
  return chars.slice(0, 2).join("").toUpperCase();
}

export function hueOf(text) {
  let hash = 0;
  for (const char of text || "") {
    hash = (hash * 31 + char.codePointAt(0)) % 360;
  }
  return hash;
}

export function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function highlight(text, terms) {
  const fragment = document.createDocumentFragment();
  if (!terms || !terms.length) {
    fragment.append(text);
    return fragment;
  }
  const pattern = new RegExp(`(${terms.map(escapeRegExp).join("|")})`, "gi");
  text.split(pattern).forEach((part, index) => {
    if (!part) return;
    if (index % 2 === 1) {
      const mark = document.createElement("mark");
      mark.textContent = part;
      fragment.append(mark);
    } else {
      fragment.append(part);
    }
  });
  return fragment;
}

/* Dates ------------------------------------------------------------------ */

export function formatTimestamp(seconds) {
  if (!seconds) return "未知";
  return new Date(seconds * 1000).toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatRelative(seconds) {
  if (!seconds) return "未知时间";
  const delta = Math.max(0, Math.round(Date.now() / 1000) - seconds);
  if (delta < 60) return "刚刚更新";
  if (delta < 3600) return `${Math.floor(delta / 60)} 分钟前更新`;
  if (delta < 86400) return `${Math.floor(delta / 3600)} 小时前更新`;
  if (delta < 86400 * 30) return `${Math.floor(delta / 86400)} 天前更新`;
  return `${formatTimestamp(seconds)} 更新`;
}

export function formatCountdown(totalSeconds) {
  const safe = Math.max(0, Math.floor(totalSeconds));
  const minutes = Math.floor(safe / 60);
  const seconds = safe % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

/* Password strength ------------------------------------------------------ */

const STRENGTH_LABELS = ["尚未填写", "弱", "较弱", "强", "很强"];

export function passwordStrength(password) {
  if (!password) return { level: 0, bits: 0, label: STRENGTH_LABELS[0] };

  let pool = 0;
  if (/[a-z]/.test(password)) pool += 26;
  if (/[A-Z]/.test(password)) pool += 26;
  if (/[0-9]/.test(password)) pool += 10;
  if (/[^a-zA-Z0-9]/.test(password)) pool += 33;

  const bits = Math.round(password.length * Math.log2(Math.max(pool, 1)));
  let level = 1;
  if (bits >= 50) level = 2;
  if (bits >= 72) level = 3;
  if (bits >= 100) level = 4;

  return { level, bits, label: STRENGTH_LABELS[level] };
}

export function paintStrength(root, result) {
  if (!root) return;
  root.dataset.level = String(result.level);
  $$(".strength-bars i", root).forEach((bar, index) => {
    bar.classList.toggle("on", index < result.level);
  });
  const text = $(".strength-label, .strength-text", root);
  if (text) {
    text.textContent = result.level ? `${result.label} · ${result.bits} bit` : result.label;
  }
}

/* Clipboard -------------------------------------------------------------- */

export async function copyToClipboard(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    /* fall through to the legacy path */
  }

  try {
    const scratch = document.createElement("textarea");
    scratch.value = text;
    scratch.setAttribute("readonly", "");
    scratch.style.position = "fixed";
    scratch.style.top = "-1000px";
    scratch.style.opacity = "0";
    document.body.append(scratch);
    scratch.select();
    const copied = document.execCommand("copy");
    scratch.remove();
    return copied;
  } catch {
    return false;
  }
}

/* Toasts ----------------------------------------------------------------- */

const TOAST_ICONS = { ok: "check", error: "alert", warn: "alert", info: "info" };

export function toast(message, tone = "ok") {
  const root = $("#toasts");
  if (!root || !message) return;

  let node = Array.from(root.children).find(
    (child) => child.dataset.message === message && !child.classList.contains("is-out"),
  );

  if (!node) {
    node = document.createElement("div");
    node.className = `toast toast--${tone}`;
    node.dataset.message = message;
    node.innerHTML = `${icon(TOAST_ICONS[tone] || "info")}<span></span>`;
    node.querySelector("span").textContent = message;
    root.append(node);
    while (root.children.length > 3) root.firstElementChild.remove();
  }

  clearTimeout(node.dismissTimer);
  node.dismissTimer = setTimeout(() => {
    node.classList.add("is-out");
    setTimeout(() => node.remove(), 200);
  }, 2600);
}

/* Confirm dialog --------------------------------------------------------- */

const confirmDialog = $("#confirm-dialog");
const confirmTitle = $("#confirm-title");
const confirmMessage = $("#confirm-message");
const confirmOk = $("#confirm-ok");
const confirmCancel = $("#confirm-cancel");
let confirmResolve = null;

function settleConfirm(value) {
  if (!confirmResolve) return;
  const resolve = confirmResolve;
  confirmResolve = null;
  if (confirmDialog.open) confirmDialog.close();
  resolve(value);
}

confirmOk?.addEventListener("click", () => settleConfirm(true));
confirmCancel?.addEventListener("click", () => settleConfirm(false));
confirmDialog?.addEventListener("cancel", (event) => {
  event.preventDefault();
  settleConfirm(false);
});
confirmDialog?.addEventListener("close", () => settleConfirm(false));

export function confirmAction({
  title = "确认操作",
  message = "",
  confirmLabel = "确定",
  danger = false,
} = {}) {
  if (!confirmDialog) return Promise.resolve(false);
  if (confirmResolve) settleConfirm(false);

  confirmTitle.textContent = title;
  confirmMessage.textContent = message;
  confirmOk.textContent = confirmLabel;
  confirmOk.className = danger ? "btn btn-danger" : "btn btn-primary";
  confirmDialog.showModal();
  confirmCancel.focus();

  return new Promise((resolve) => {
    confirmResolve = resolve;
  });
}
