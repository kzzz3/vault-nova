use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt as AutoStartManagerExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::app_core::{AppCore, AppStatus};
use crate::desktop_prefs::{self, DesktopPreferences, MAX_TIMEOUT_MINUTES, MIN_AUTO_LOCK_MINUTES};
use crate::vault::{Entry, current_timestamp};

const MAIN_WINDOW_LABEL: &str = "main";
const TRAY_ID: &str = "vault_nova_tray";
const EVENT_VAULT_LOCKED: &str = "vault-locked";
const AUTOSTART_HIDDEN_ARG: &str = "--hidden";

const MENU_TOGGLE: &str = "tray_toggle";
const MENU_LOCK: &str = "tray_lock";
const MENU_QUIT: &str = "tray_quit";

#[derive(Default)]
struct ShortcutRegistration {
    registered: Option<String>,
    error: Option<String>,
}

struct HideGraceDeadline {
    mono: Instant,
    wall: u64,
}

impl HideGraceDeadline {
    fn from_seconds(seconds: u64) -> Result<Self> {
        Ok(Self {
            mono: Instant::now() + Duration::from_secs(seconds),
            wall: current_timestamp()?.saturating_add(seconds),
        })
    }

    fn is_expired(&self, now_mono: Instant, now_wall: u64) -> bool {
        now_mono >= self.mono || now_wall >= self.wall
    }
}

pub struct DesktopShellState {
    prefs_path: PathBuf,
    prefs: Mutex<DesktopPreferences>,
    shortcut: Mutex<ShortcutRegistration>,
    hide_grace_deadline: Mutex<Option<HideGraceDeadline>>,
    clipboard_dirty: AtomicBool,
}

impl DesktopShellState {
    pub fn new(vault_path: &Path) -> Self {
        let prefs_path = preferences_path(vault_path);
        let prefs = desktop_prefs::load(&prefs_path).unwrap_or_default();

        Self {
            prefs_path,
            prefs: Mutex::new(prefs),
            shortcut: Mutex::new(ShortcutRegistration::default()),
            hide_grace_deadline: Mutex::new(None),
            clipboard_dirty: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> Result<DesktopPreferences> {
        let guard = self
            .prefs
            .lock()
            .map_err(|_| anyhow!("desktop preferences lock poisoned"))?;
        Ok(guard.clone())
    }

    pub fn replace(&self, next: DesktopPreferences) -> Result<DesktopPreferences> {
        let next = next.sanitized();
        let mut guard = self
            .prefs
            .lock()
            .map_err(|_| anyhow!("desktop preferences lock poisoned"))?;
        desktop_prefs::save(&self.prefs_path, &next)?;
        *guard = next.clone();
        Ok(next)
    }

    pub fn update(
        &self,
        updater: impl FnOnce(&mut DesktopPreferences),
    ) -> Result<DesktopPreferences> {
        let mut guard = self
            .prefs
            .lock()
            .map_err(|_| anyhow!("desktop preferences lock poisoned"))?;
        let mut next = guard.clone();
        updater(&mut next);
        let next = next.sanitized();
        desktop_prefs::save(&self.prefs_path, &next)?;
        *guard = next.clone();
        Ok(next)
    }

    fn registered_shortcut(&self) -> Result<Option<String>> {
        let guard = self
            .shortcut
            .lock()
            .map_err(|_| anyhow!("shortcut state lock poisoned"))?;
        Ok(guard.registered.clone())
    }

    fn set_shortcut_state(&self, registered: Option<String>, error: Option<String>) -> Result<()> {
        let mut guard = self
            .shortcut
            .lock()
            .map_err(|_| anyhow!("shortcut state lock poisoned"))?;
        guard.registered = registered;
        guard.error = error;
        Ok(())
    }

    fn shortcut_feedback(&self) -> Result<(bool, Option<String>)> {
        let guard = self
            .shortcut
            .lock()
            .map_err(|_| anyhow!("shortcut state lock poisoned"))?;
        Ok((guard.registered.is_some(), guard.error.clone()))
    }

    fn schedule_hide_grace_lock(&self, seconds: u64) -> Result<()> {
        let deadline = HideGraceDeadline::from_seconds(seconds)?;
        let mut guard = self
            .hide_grace_deadline
            .lock()
            .map_err(|_| anyhow!("hide grace lock poisoned"))?;
        *guard = Some(deadline);
        Ok(())
    }

    fn clear_hide_grace_lock(&self) -> Result<()> {
        let mut guard = self
            .hide_grace_deadline
            .lock()
            .map_err(|_| anyhow!("hide grace lock poisoned"))?;
        *guard = None;
        Ok(())
    }

    fn should_lock_after_hide_grace(&self) -> Result<bool> {
        let now_mono = Instant::now();
        let now_wall = current_timestamp()?;
        let mut guard = self
            .hide_grace_deadline
            .lock()
            .map_err(|_| anyhow!("hide grace lock poisoned"))?;

        if guard
            .as_ref()
            .is_some_and(|deadline| deadline.is_expired(now_mono, now_wall))
        {
            *guard = None;
            return Ok(true);
        }
        Ok(false)
    }

    fn mark_clipboard_dirty(&self) {
        self.clipboard_dirty.store(true, Ordering::SeqCst);
    }

    fn clear_clipboard_if_dirty(&self) {
        if self.clipboard_dirty.swap(false, Ordering::SeqCst) {
            clear_system_clipboard();
        }
    }
}

#[derive(Debug, Serialize)]
struct EntriesPayload {
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct UpsertEntryPayload {
    service: String,
    username: String,
    password: String,
    notes: Option<String>,
    original_service: Option<String>,
    original_username: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeleteEntryPayload {
    service: String,
    username: Option<String>,
}

#[derive(Debug, Serialize)]
struct DeleteResult {
    removed: usize,
}

#[derive(Debug, Serialize)]
struct PasswordPayload {
    password: String,
}

#[derive(Debug, Deserialize)]
struct VaultTransferPayload {
    file_path: String,
}

#[derive(Debug, Deserialize)]
struct PickVaultPathPayload {
    hint_path: Option<String>,
}

#[derive(Debug, Serialize)]
struct VaultTransferResult {
    file_path: String,
    entries: usize,
}

#[derive(Debug, Serialize)]
struct DesktopPreferencesPayload {
    always_on_top: bool,
    auto_lock_minutes: u64,
    hide_grace_minutes: u64,
    global_toggle_shortcut: String,
    global_shortcut_registered: bool,
    global_shortcut_error: Option<String>,
    launch_at_startup: bool,
}

impl DesktopPreferencesPayload {
    fn from_prefs(
        value: &DesktopPreferences,
        global_shortcut_registered: bool,
        global_shortcut_error: Option<String>,
    ) -> Self {
        Self {
            always_on_top: value.always_on_top,
            auto_lock_minutes: value.auto_lock_minutes,
            hide_grace_minutes: value.hide_grace_minutes,
            global_toggle_shortcut: value.global_toggle_shortcut.clone(),
            global_shortcut_registered,
            global_shortcut_error,
            launch_at_startup: value.launch_at_startup,
        }
    }
}

#[derive(Debug, Deserialize)]
struct SetDesktopPreferencesPayload {
    always_on_top: Option<bool>,
    auto_lock_minutes: Option<u64>,
    hide_grace_minutes: Option<u64>,
    global_toggle_shortcut: Option<String>,
    launch_at_startup: Option<bool>,
}

#[tauri::command]
fn get_app_status(
    app: AppHandle,
    state: tauri::State<'_, AppCore>,
    shell: tauri::State<'_, DesktopShellState>,
) -> Result<AppStatus, String> {
    if shell
        .should_lock_after_hide_grace()
        .map_err(|error| error.to_string())?
    {
        lock_and_notify(&app, Some("grace")).map_err(|error| error.to_string())?;
    }
    state.status().map_err(|error| error.to_string())
}

#[tauri::command]
fn setup_vault(
    state: tauri::State<'_, AppCore>,
    master_password: String,
    confirm_password: String,
) -> Result<(), String> {
    state
        .setup(master_password, confirm_password)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn unlock_vault(state: tauri::State<'_, AppCore>, master_password: String) -> Result<(), String> {
    state
        .unlock(master_password)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn list_entries(state: tauri::State<'_, AppCore>) -> Result<EntriesPayload, String> {
    let entries = state.list_entries().map_err(|error| error.to_string())?;
    Ok(EntriesPayload { entries })
}

#[tauri::command]
fn lock_vault(
    state: tauri::State<'_, AppCore>,
    shell: tauri::State<'_, DesktopShellState>,
) -> Result<(), String> {
    state.lock().map_err(|error| error.to_string())?;
    let _ = shell.clear_hide_grace_lock();
    shell.clear_clipboard_if_dirty();
    Ok(())
}

#[tauri::command]
fn mark_clipboard_sensitive(shell: tauri::State<'_, DesktopShellState>) {
    shell.mark_clipboard_dirty();
}

#[tauri::command]
fn clear_sensitive_clipboard(shell: tauri::State<'_, DesktopShellState>) {
    shell.clear_clipboard_if_dirty();
}

#[tauri::command]
fn upsert_entry(
    state: tauri::State<'_, AppCore>,
    payload: UpsertEntryPayload,
) -> Result<(), String> {
    let original = match (payload.original_service, payload.original_username) {
        (Some(service), Some(username)) => Some((service, username)),
        _ => None,
    };
    state
        .upsert_entry(
            payload.service,
            payload.username,
            payload.password,
            payload.notes,
            original,
        )
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn delete_entry(
    state: tauri::State<'_, AppCore>,
    payload: DeleteEntryPayload,
) -> Result<DeleteResult, String> {
    let removed = state
        .delete_entry(payload.service, payload.username)
        .map_err(|error| error.to_string())?;
    Ok(DeleteResult { removed })
}

#[tauri::command]
fn generate_password(
    state: tauri::State<'_, AppCore>,
    length: usize,
    include_numbers: bool,
    include_symbols: bool,
) -> Result<PasswordPayload, String> {
    let password = state
        .generate_password(length, include_numbers, include_symbols)
        .map_err(|error| error.to_string())?;
    Ok(PasswordPayload { password })
}

#[tauri::command]
fn export_plain_vault(
    state: tauri::State<'_, AppCore>,
    payload: VaultTransferPayload,
) -> Result<VaultTransferResult, String> {
    let path = payload.file_path.trim();
    if path.is_empty() {
        return Err("导出路径不能为空".to_string());
    }

    let (resolved_path, entries) = state
        .export_plain_json(PathBuf::from(path))
        .map_err(|error| error.to_string())?;

    Ok(VaultTransferResult {
        file_path: resolved_path.display().to_string(),
        entries,
    })
}

#[tauri::command]
fn import_plain_vault(
    state: tauri::State<'_, AppCore>,
    payload: VaultTransferPayload,
) -> Result<VaultTransferResult, String> {
    let path = payload.file_path.trim();
    if path.is_empty() {
        return Err("导入路径不能为空".to_string());
    }

    let (resolved_path, entries) = state
        .import_plain_json(PathBuf::from(path))
        .map_err(|error| error.to_string())?;

    Ok(VaultTransferResult {
        file_path: resolved_path.display().to_string(),
        entries,
    })
}

#[tauri::command]
async fn pick_export_plain_vault_path(payload: PickVaultPathPayload) -> Option<String> {
    let dialog = rfd::AsyncFileDialog::new()
        .add_filter("JSON", &["json"])
        .set_file_name("vault-plain.json");
    let dialog = apply_async_picker_hint(dialog, payload.hint_path.as_deref(), true);
    dialog
        .save_file()
        .await
        .map(|handle| handle.path().display().to_string())
}

#[tauri::command]
async fn pick_import_plain_vault_path(payload: PickVaultPathPayload) -> Option<String> {
    let dialog = rfd::AsyncFileDialog::new().add_filter("JSON", &["json"]);
    let dialog = apply_async_picker_hint(dialog, payload.hint_path.as_deref(), false);
    dialog
        .pick_file()
        .await
        .map(|handle| handle.path().display().to_string())
}

#[tauri::command]
fn get_desktop_preferences(
    app: AppHandle,
    state: tauri::State<'_, DesktopShellState>,
) -> Result<DesktopPreferencesPayload, String> {
    let mut prefs = state.snapshot().map_err(|error| error.to_string())?;

    if let Ok(actual) = query_launch_at_startup_state(&app)
        && prefs.launch_at_startup != actual
    {
        prefs = state
            .update(|preferences| {
                preferences.launch_at_startup = actual;
            })
            .map_err(|error| error.to_string())?;
    }

    let (registered, error) = state
        .shortcut_feedback()
        .map_err(|error| error.to_string())?;
    Ok(DesktopPreferencesPayload::from_prefs(
        &prefs, registered, error,
    ))
}

#[tauri::command]
fn set_desktop_preferences(
    app: AppHandle,
    state: tauri::State<'_, DesktopShellState>,
    payload: SetDesktopPreferencesPayload,
) -> Result<DesktopPreferencesPayload, String> {
    let current = state.snapshot().map_err(|error| error.to_string())?;
    let next_auto_lock_minutes = payload
        .auto_lock_minutes
        .unwrap_or(current.auto_lock_minutes);
    let next_hide_grace_minutes = payload
        .hide_grace_minutes
        .unwrap_or(current.hide_grace_minutes);
    let next_shortcut = payload
        .global_toggle_shortcut
        .as_deref()
        .map(str::trim)
        .unwrap_or(&current.global_toggle_shortcut)
        .to_string();

    if !(MIN_AUTO_LOCK_MINUTES..=MAX_TIMEOUT_MINUTES).contains(&next_auto_lock_minutes) {
        return Err("自动锁定时间需在 1 到 120 分钟".to_string());
    }
    if next_hide_grace_minutes > MAX_TIMEOUT_MINUTES {
        return Err("免登录时间需在 0 到 120 分钟".to_string());
    }
    if next_hide_grace_minutes > next_auto_lock_minutes {
        return Err("免登录时间不能超过自动锁定时间".to_string());
    }
    if next_shortcut.is_empty() {
        return Err("global shortcut cannot be empty".to_string());
    }

    let mut next = DesktopPreferences {
        always_on_top: payload.always_on_top.unwrap_or(current.always_on_top),
        auto_lock_minutes: next_auto_lock_minutes,
        hide_grace_minutes: next_hide_grace_minutes,
        global_toggle_shortcut: next_shortcut,
        launch_at_startup: payload
            .launch_at_startup
            .unwrap_or(current.launch_at_startup),
    };

    let previous_shortcut = state
        .registered_shortcut()
        .map_err(|error| error.to_string())?;
    let shortcut_changed = payload.global_toggle_shortcut.is_some();

    if shortcut_changed {
        update_global_shortcut(&app, &state, &next.global_toggle_shortcut)
            .map_err(|error| error.to_string())?;
    }

    if let Some(launch_at_startup) = payload.launch_at_startup {
        let applied = apply_launch_at_startup_preference(&app, launch_at_startup);
        match applied {
            Ok(actual) if actual == launch_at_startup => {
                next.launch_at_startup = actual;
            }
            Ok(_) => {
                if shortcut_changed && let Some(prev) = previous_shortcut.as_deref() {
                    let _ = update_global_shortcut(&app, &state, prev);
                }
                return Err("开机启动状态未生效，请检查系统权限后重试".to_string());
            }
            Err(error) => {
                if shortcut_changed && let Some(prev) = previous_shortcut.as_deref() {
                    let _ = update_global_shortcut(&app, &state, prev);
                }
                return Err(error.to_string());
            }
        }
    } else if let Ok(actual) = query_launch_at_startup_state(&app) {
        next.launch_at_startup = actual;
    }

    let app_core = app.state::<AppCore>();
    app_core
        .set_session_timeout_minutes(next.auto_lock_minutes)
        .map_err(|error| error.to_string())?;
    apply_preferences_to_main_window(&app, &next).map_err(|error| error.to_string())?;

    let saved = state.replace(next).map_err(|error| error.to_string())?;
    let (registered, error) = state
        .shortcut_feedback()
        .map_err(|error| error.to_string())?;
    Ok(DesktopPreferencesPayload::from_prefs(
        &saved, registered, error,
    ))
}

pub fn run(vault_path: PathBuf) -> Result<()> {
    let shell_state = DesktopShellState::new(&vault_path);
    let start_hidden = std::env::args().any(|arg| arg == AUTOSTART_HIDDEN_ARG);

    let shortcut_plugin = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                let _ = toggle_main_visibility(app);
            }
        })
        .build();

    tauri::Builder::default()
        .manage(AppCore::new(vault_path))
        .manage(shell_state)
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_HIDDEN_ARG]),
        ))
        .plugin(shortcut_plugin)
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            let _ = summon_main_window(app);
        }))
        .setup(move |app| {
            let handle = app.handle().clone();
            setup_tray(&handle).map_err(|error| anyhow!(error))?;

            let state = handle.state::<DesktopShellState>();
            let prefs = state.snapshot().map_err(|error| anyhow!(error))?;
            let app_core = handle.state::<AppCore>();
            app_core
                .set_session_timeout_minutes(prefs.auto_lock_minutes)
                .map_err(|error| anyhow!(error))?;

            match apply_launch_at_startup_preference(&handle, prefs.launch_at_startup) {
                Ok(actual) if actual != prefs.launch_at_startup => {
                    let _ = state.update(|preferences| {
                        preferences.launch_at_startup = actual;
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("Failed to apply autostart preference: {error:#}");
                }
            }

            if let Err(error) =
                update_global_shortcut(&handle, &state, &prefs.global_toggle_shortcut)
            {
                eprintln!(
                    "Failed to register global shortcut '{}': {error:#}",
                    prefs.global_toggle_shortcut
                );
            }

            apply_preferences_to_main_window(&handle, &prefs).map_err(|error| anyhow!(error))?;
            if start_hidden && let Ok(window) = main_window(&handle) {
                let _ = window.hide();
            }
            Ok(())
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if let Err(error) = handle_menu_action(app, id) {
                eprintln!("Tray action failed ({id}): {error:#}");
            }
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = hide_main_window(window.app_handle());
            }
            WindowEvent::Resized(_) => {
                if window.is_minimized().unwrap_or(false) {
                    let _ = hide_main_window(window.app_handle());
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_app_status,
            setup_vault,
            unlock_vault,
            lock_vault,
            mark_clipboard_sensitive,
            clear_sensitive_clipboard,
            list_entries,
            upsert_entry,
            delete_entry,
            generate_password,
            export_plain_vault,
            import_plain_vault,
            pick_export_plain_vault_path,
            pick_import_plain_vault_path,
            get_desktop_preferences,
            set_desktop_preferences,
        ])
        .run(tauri::generate_context!())
        .map_err(|error| anyhow!("failed to run desktop app: {error}"))?;

    Ok(())
}

fn preferences_path(vault_path: &Path) -> PathBuf {
    let prefs_file_name = "setting.json";
    match vault_path.parent() {
        Some(parent) => parent.join(prefs_file_name),
        None => PathBuf::from(prefs_file_name),
    }
}

fn setup_tray(app: &AppHandle) -> Result<()> {
    let toggle = MenuItem::with_id(app, MENU_TOGGLE, "唤起 / 隐藏", true, None::<&str>)?;
    let lock = MenuItem::with_id(app, MENU_LOCK, "锁定密码库", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出 Vault Nova", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&toggle, &lock, &separator, &quit])?;

    let mut tray_builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("Vault Nova")
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = toggle_main_visibility(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        tray_builder = tray_builder.icon(icon);
    }

    tray_builder.build(app)?;
    Ok(())
}

fn handle_menu_action(app: &AppHandle, action_id: &str) -> Result<()> {
    match action_id {
        MENU_TOGGLE => {
            let _ = toggle_main_visibility(app)?;
        }
        MENU_LOCK => {
            lock_and_notify(app, Some("manual"))?;
            summon_main_window(app)?;
        }
        MENU_QUIT => {
            app.state::<DesktopShellState>().clear_clipboard_if_dirty();
            let _ = app.state::<AppCore>().lock();
            app.exit(0);
        }
        _ => {}
    }
    Ok(())
}

fn lock_and_notify(app: &AppHandle, reason: Option<&str>) -> Result<()> {
    let app_core = app.state::<AppCore>();
    app_core.lock()?;
    let state = app.state::<DesktopShellState>();
    let _ = state.clear_hide_grace_lock();
    state.clear_clipboard_if_dirty();
    let _ = app.emit(EVENT_VAULT_LOCKED, reason.unwrap_or(""));
    Ok(())
}

fn apply_preferences_to_main_window(app: &AppHandle, prefs: &DesktopPreferences) -> Result<()> {
    let window = main_window(app)?;
    window
        .set_always_on_top(prefs.always_on_top)
        .context("failed to apply always-on-top preference")?;
    Ok(())
}

fn hide_main_window(app: &AppHandle) -> Result<()> {
    let state = app.state::<DesktopShellState>();
    let prefs = state.snapshot()?;
    let minutes = prefs
        .hide_grace_minutes
        .min(prefs.auto_lock_minutes)
        .min(MAX_TIMEOUT_MINUTES);

    if minutes == 0 {
        lock_and_notify(app, Some("hide"))?;
    } else {
        state.schedule_hide_grace_lock(minutes.saturating_mul(60))?;
    }

    let window = main_window(app)?;
    window.hide().context("failed to hide main window")?;
    Ok(())
}

fn summon_main_window(app: &AppHandle) -> Result<()> {
    let state = app.state::<DesktopShellState>();
    if state.should_lock_after_hide_grace()? {
        lock_and_notify(app, Some("grace"))?;
    }

    let window = main_window(app)?;
    if window.is_minimized().unwrap_or(false) {
        window.unminimize().context("failed to unminimize window")?;
    }

    let prefs = state.snapshot()?;
    let _ = state.clear_hide_grace_lock();

    window.show().context("failed to show main window")?;
    window
        .set_always_on_top(prefs.always_on_top)
        .context("failed to set always-on-top")?;
    window.set_focus().context("failed to focus main window")?;
    Ok(())
}

fn toggle_main_visibility(app: &AppHandle) -> Result<bool> {
    let window = main_window(app)?;
    if window
        .is_visible()
        .context("failed to inspect visibility")?
    {
        hide_main_window(app)?;
        Ok(false)
    } else {
        summon_main_window(app)?;
        Ok(true)
    }
}

fn update_global_shortcut(
    app: &AppHandle,
    state: &DesktopShellState,
    shortcut: &str,
) -> Result<()> {
    let normalized = shortcut.trim();
    if normalized.is_empty() {
        let _ = state.set_shortcut_state(None, Some("全局快捷键不能为空".to_string()));
        return Err(anyhow!("global shortcut cannot be empty"));
    }

    let current = state.registered_shortcut()?;
    if let Some(existing) = current.as_ref() {
        if existing.eq_ignore_ascii_case(normalized) {
            state.set_shortcut_state(Some(existing.clone()), None)?;
            return Ok(());
        }
        let _ = app.global_shortcut().unregister(existing.as_str());
    }

    if let Err(error) = app.global_shortcut().register(normalized) {
        // Restore the previous working shortcut instead of leaving none registered.
        let restored = current
            .as_deref()
            .filter(|prev| app.global_shortcut().register(*prev).is_ok())
            .map(str::to_string);
        let message = format!("快捷键 '{normalized}' 注册失败，可能与系统或其他软件冲突");
        let _ = state.set_shortcut_state(restored, Some(message.clone()));
        return Err(anyhow!("{message}: {error}"));
    }

    state.set_shortcut_state(Some(normalized.to_string()), None)?;
    Ok(())
}

fn main_window(app: &AppHandle) -> Result<WebviewWindow> {
    app.get_webview_window(MAIN_WINDOW_LABEL)
        .ok_or_else(|| anyhow!("main window '{MAIN_WINDOW_LABEL}' was not found"))
}

fn query_launch_at_startup_state(app: &AppHandle) -> Result<bool> {
    app.autolaunch()
        .is_enabled()
        .context("failed to query launch-at-startup status")
}

fn apply_launch_at_startup_preference(app: &AppHandle, enabled: bool) -> Result<bool> {
    let is_enabled = query_launch_at_startup_state(app)?;
    if enabled && !is_enabled {
        app.autolaunch()
            .enable()
            .context("failed to enable launch-at-startup")?;
    } else if !enabled && is_enabled {
        app.autolaunch()
            .disable()
            .context("failed to disable launch-at-startup")?;
    }

    query_launch_at_startup_state(app)
}

fn apply_async_picker_hint(
    mut dialog: rfd::AsyncFileDialog,
    hint_path: Option<&str>,
    include_file_name: bool,
) -> rfd::AsyncFileDialog {
    let Some(raw_hint) = hint_path.map(str::trim).filter(|value| !value.is_empty()) else {
        return dialog;
    };

    let hint = PathBuf::from(raw_hint);
    if hint.is_absolute() {
        if hint.is_dir() {
            dialog = dialog.set_directory(&hint);
        } else if let Some(parent) = hint.parent().filter(|path| !path.as_os_str().is_empty()) {
            dialog = dialog.set_directory(parent);
        }
    }

    if include_file_name
        && let Some(file_name) = hint
            .file_name()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
    {
        dialog = dialog.set_file_name(file_name);
    }

    dialog
}

#[cfg(target_os = "windows")]
fn clear_system_clipboard() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn CloseClipboard() -> i32;
    }

    // SAFETY: Standard Win32 clipboard clearing with a null owner window.
    unsafe {
        if OpenClipboard(core::ptr::null_mut()) != 0 {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn clear_system_clipboard() {}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tempfile::tempdir;

    use super::{DesktopShellState, HideGraceDeadline};
    use crate::desktop_prefs::DesktopPreferences;

    #[test]
    fn hide_grace_deadline_tracks_expiration_and_clear() {
        let dir = tempdir().expect("temp dir should be created");
        let state = DesktopShellState::new(&dir.path().join("vault.json"));

        assert!(
            !state
                .should_lock_after_hide_grace()
                .expect("check should succeed")
        );

        state
            .schedule_hide_grace_lock(60)
            .expect("schedule should succeed");
        assert!(
            !state
                .should_lock_after_hide_grace()
                .expect("check should succeed")
        );

        {
            let mut guard = state
                .hide_grace_deadline
                .lock()
                .expect("lock should succeed");
            *guard = Some(HideGraceDeadline {
                mono: Instant::now() - Duration::from_secs(1),
                wall: 0,
            });
        }
        assert!(
            state
                .should_lock_after_hide_grace()
                .expect("check should succeed")
        );
        assert!(
            !state
                .should_lock_after_hide_grace()
                .expect("should reset after firing")
        );
    }

    #[test]
    fn shell_state_replace_persists_and_sanitizes() {
        let dir = tempdir().expect("temp dir should be created");
        let state = DesktopShellState::new(&dir.path().join("vault.json"));

        let saved = state
            .replace(DesktopPreferences {
                always_on_top: true,
                auto_lock_minutes: 10,
                hide_grace_minutes: 30,
                global_toggle_shortcut: "  Ctrl+Alt+V  ".to_string(),
                launch_at_startup: false,
            })
            .expect("replace should succeed");

        assert_eq!(saved.auto_lock_minutes, 10);
        assert_eq!(saved.hide_grace_minutes, 10);
        assert_eq!(saved.global_toggle_shortcut, "Ctrl+Alt+V");

        let reloaded = DesktopShellState::new(&dir.path().join("vault.json"));
        assert_eq!(reloaded.snapshot().expect("snapshot should succeed"), saved);
    }
}
