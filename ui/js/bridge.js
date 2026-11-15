/**
 * Tauri bridge: the only place that talks to the Rust core.
 * Every command name and argument shape must stay in sync with src/desktop.rs.
 */

const tauri = window.__TAURI__;
const invoke = tauri && tauri.core && tauri.core.invoke;

export const bridgeReady = typeof invoke === "function";

/* Backend errors are English Rust strings; map the ones users can actually hit. */
const MESSAGES = [
  [/failed to decrypt vault|wrong master password/i, "主密码不正确，或保险库文件已损坏"],
  [/master password cannot be empty/i, "主密码不能为空"],
  [/passwords do not match/i, "两次输入的主密码不一致"],
  [/vault already exists/i, "保险库已存在，请直接解锁"],
  [/vault does not exist/i, "本机还没有保险库，请先创建"],
  [/session expired|vault is locked/i, "会话已过期，请重新解锁"],
  [/service, username and password are required/i, "服务名、用户名和密码都不能为空"],
  [/service is required/i, "服务名不能为空"],
  [/no matching entry found/i, "没有找到匹配的条目"],
  [/plain vault JSON format is invalid/i, "备份文件不是有效的 JSON"],
  [/unsupported plain vault format/i, "备份文件版本不受支持"],
  [/imported entries must include non-empty/i, "备份中存在缺少必填字段的条目"],
  [/failed to read import file/i, "无法读取备份文件"],
  [/failed to write exported vault/i, "无法写入导出文件"],
  [/global shortcut cannot be empty/i, "全局快捷键不能为空"],
];

function normalizeError(error) {
  if (typeof error === "string") return error;
  if (error && typeof error.message === "string") return error.message;
  try {
    return JSON.stringify(error);
  } catch {
    return "操作失败";
  }
}

export function humanizeError(error) {
  const raw = normalizeError(error).trim();
  for (const [pattern, text] of MESSAGES) {
    if (pattern.test(raw)) return text;
  }
  return raw || "操作失败";
}

export function isSessionError(error) {
  return /locked|expired/i.test(normalizeError(error));
}

async function call(command, args) {
  if (!bridgeReady) throw new Error("无法连接 Tauri API，请使用桌面客户端启动");
  try {
    return await invoke(command, args);
  } catch (error) {
    throw new Error(humanizeError(error));
  }
}

export const api = {
  status: () => call("get_app_status"),
  setup: (masterPassword, confirmPassword) =>
    call("setup_vault", { masterPassword, confirmPassword }),
  unlock: (masterPassword) => call("unlock_vault", { masterPassword }),
  lock: () => call("lock_vault"),

  list: () => call("list_entries"),
  upsert: (payload) => call("upsert_entry", { payload }),
  remove: (payload) => call("delete_entry", { payload }),

  generate: (length, includeNumbers, includeSymbols) =>
    call("generate_password", { length, includeNumbers, includeSymbols }),

  pickExportPath: (hintPath) =>
    call("pick_export_plain_vault_path", { payload: { hint_path: hintPath } }),
  pickImportPath: (hintPath) =>
    call("pick_import_plain_vault_path", { payload: { hint_path: hintPath } }),
  exportVault: (filePath) => call("export_plain_vault", { payload: { file_path: filePath } }),
  importVault: (filePath) => call("import_plain_vault", { payload: { file_path: filePath } }),

  preferences: () => call("get_desktop_preferences"),
  savePreferences: (payload) => call("set_desktop_preferences", { payload }),
};
