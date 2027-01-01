// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::PathBuf;
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, Utc};
use iced::event::{self, Event as IcedEvent};
use iced::keyboard::{self, key::Named, Key, Modifiers};
use iced::widget::{
    button, column, container, horizontal_space, image as iced_image, rich_text, row, scrollable,
    span, text, text_editor, text_input, Column, Row,
};
use iced::window;
use iced::{Alignment, Color, Element, Length, Size, Subscription, Task, Theme};
use image::ImageFormat;
use secopy_core::model::format_byte_size;
use secopy_core::{
    apply_transform, expand_snippet_placeholders, has_snippet_placeholders, highlight_char_mask,
    AppConfig, AppPaths, ClipboardContent, ClipboardGuard, ClipboardItem, ContentKind, HotkeySpec,
    ItemFilter, Tab, TextTransform, ThemeMode, APP_NAME, DEFAULT_QUICK_SEARCH_SHORTCUT,
};
use secopy_crypto::{KeyringStore, SensitiveDetector};
use secopy_ipc::{IpcCommand, IpcRequest, IpcResponse, IpcServerGuard};
use secopy_platform::{
    ClipboardHandle, ShortcutEvent, ShortcutHandle, ShortcutStatus, TrayEvent, TrayHandle,
    TrayMenuEntry,
};
use secopy_script::ScriptEngine;
use secopy_storage::{export_backup, import_backup, sync_tab_with_folder, SearchResult, Storage};
use tracing::{info, warn};

use crate::bridge::{AppEvent, EventBridge};
use crate::ui::icons::{glyph, icon_btn, Icon, IconTone};
use crate::ui::{style, system_theme};

const MAX_DISPLAY_ITEMS: usize = 250;
const INITIAL_VISIBLE_ITEMS: usize = 40;
const VISIBLE_ITEMS_STEP: usize = 40;
const QUICK_SEARCH_LIMIT: usize = 50;
const QUICK_SEARCH_WIDTH: f32 = 520.0;
const QUICK_SEARCH_HEIGHT: f32 = 290.0;
const QUICK_SEARCH_OPACITY: f32 = 0.90;
const QUICK_SEARCH_UNFOCUS_GRACE: StdDuration = StdDuration::from_millis(250);
const TRAY_RECENT_COUNT: usize = 5;
const APP_ICON_PNG: &[u8] = include_bytes!("../../../../assets/icons/secopy-64.png");

pub struct BootData {
    pub paths: AppPaths,
    pub config: AppConfig,
    pub storage: Storage,
    pub script_engine: ScriptEngine,
    pub clipboard: ClipboardHandle,
    pub tray: TrayHandle,
    pub shortcut: ShortcutHandle,
    pub bridge: EventBridge,
    pub start_hidden: bool,
    pub start_in_quick_search: bool,
    pub ipc_guard: IpcServerGuard,
    pub runtime: tokio::runtime::Runtime,
}

#[derive(Debug, Clone)]
pub enum Message {
    Background(AppEvent),
    WindowCloseRequested(window::Id),
    WindowOpened(window::Id),
    WindowFocused(window::Id),
    WindowUnfocused(window::Id),
    QuickSearchOpened(window::Id),
    QuickSearchQueryChanged(String),
    QuickSearchClearQuery,
    QuickSearchClearHistory,
    QuickSearchCopyItem(i64),
    QuickSearchOpenDashboard,
    ShortcutInputChanged(String),
    ToggleRecordShortcut,
    SaveShortcutConfig,
    ResetShortcutConfig,
    SearchChanged(String),
    ClearSearch,
    FilterKindChanged(Option<ContentKind>),
    ToggleFilterPinned,
    FilterTagChanged(Option<String>),
    SelectTab(i64),
    SelectSyncTab(i64),
    ToggleNewTabInput,
    NewTabNameChanged(String),
    ToggleNewTabEncrypted,
    CreateTabSubmitted,
    DeleteTab(i64),
    SelectItem(usize),
    CopyItem(i64),
    CopyItemPlainText(i64),
    OpenPreview(i64),
    ClosePreview,
    SaveImageRequested(i64),
    SaveImageFilePicked(i64, Option<PathBuf>),
    ToggleTransformBar(i64),
    ApplyTransform(i64, TextTransform),
    CloseTransformBar,
    DeleteItem(i64),
    TogglePinItem(i64),
    StartAddTag(i64),
    TagInputChanged(String),
    SubmitAddTag,
    RemoveTag(i64, String),
    StartEditNote(i64),
    NoteInputChanged(String),
    SubmitNote,
    CancelMetaEditor,
    ToggleRevealItem(i64),
    MoveItemUp(i64),
    MoveItemDown(i64),
    MoveItemToTab(i64, i64),
    StartEditItem(i64),
    StartNewItem,
    EditorAction(text_editor::Action),
    SaveEditor,
    CancelEditor,
    ToggleMonitoring,
    ToggleTheme,
    SetTheme(ThemeMode),
    ToggleSettings,
    ToggleHideOnCopy,
    ToggleAutoPaste,
    ToggleExpandSnippets,
    ToggleStartHidden,
    ToggleAutostart,
    ToggleIgnoreWhitespace,
    ToggleAutoDetectSensitive,
    ToggleMaskSensitive,
    ToggleIgnorePasswordManagers,
    ToggleUseKeyring,
    IgnoredAppsInputChanged(String),
    SaveIgnoredApps,
    MaxItemsInputChanged(String),
    SensitiveTtlInputChanged(String),
    VaultAutoLockInputChanged(String),
    SaveNumericSettings,
    BackupPassphraseChanged(String),
    StartExportBackup,
    ExportBackupPicked(Option<PathBuf>),
    StartImportBackup,
    ImportBackupPicked(Option<PathBuf>),
    ClearActiveTab,
    SyncDirInputChanged(String),
    BrowseSyncFolder,
    SyncFolderPicked(Option<PathBuf>),
    SaveSyncDirAndSync,
    SyncActiveTabNow,
    ClearSyncDir,
    ReloadScripts,
    ToggleVaultPanel,
    VaultPassphraseChanged(String),
    VaultConfirmChanged(String),
    ToggleSaveToKeyring,
    SubmitVaultPassphrase,
    LockVaultNow,
    ForgetKeyringPassphrase,
    DismissBanner,
    LoadMoreItems,
    KeyPressed(window::Id, Key, Modifiers),
}

enum EditorState {
    Closed,
    EditingItem {
        item_id: i64,
        content: text_editor::Content,
    },
    CreatingNew {
        content: text_editor::Content,
    },
}

enum MetaEditorState {
    Closed,
    AddingTag { item_id: i64, value: String },
    EditingNote { item_id: i64, value: String },
}

struct PreviewState {
    item: ClipboardItem,
    image_handle: Option<iced_image::Handle>,
}

pub struct SecopyApp {
    paths: AppPaths,
    config: AppConfig,
    guard: ClipboardGuard,
    detector: SensitiveDetector,
    keyring: KeyringStore,
    storage: Storage,
    script_engine: ScriptEngine,
    clipboard: ClipboardHandle,
    tray: TrayHandle,
    shortcut: ShortcutHandle,
    shortcut_status: ShortcutStatus,
    shortcut_input: String,
    recording_shortcut: bool,
    autostart_enabled: bool,
    bridge: EventBridge,
    _ipc_guard: IpcServerGuard,
    _runtime: tokio::runtime::Runtime,

    main_window: Option<window::Id>,
    quick_search_window: Option<window::Id>,
    focused_window: Option<window::Id>,
    quick_search_opened_at: Option<Instant>,
    quick_search_had_focus: bool,
    app_logo: iced_image::Handle,
    search_input_id: text_input::Id,
    quick_search_input_id: text_input::Id,
    quick_search_scroll_id: scrollable::Id,
    new_tab_input_id: text_input::Id,
    vault_input_id: text_input::Id,
    meta_input_id: text_input::Id,

    tabs: Vec<Tab>,
    active_tab_id: i64,
    items: Vec<ClipboardItem>,
    main_match_snippets: HashMap<i64, String>,
    available_tags: Vec<String>,
    image_thumbs: HashMap<i64, iced_image::Handle>,
    revealed_items: HashSet<i64>,

    quick_search_query: String,
    quick_search_results: Vec<SearchResult>,
    quick_search_selected: usize,
    quick_search_thumbs: HashMap<i64, iced_image::Handle>,

    filter: ItemFilter,
    selected_index: usize,
    visible_limit: usize,
    editor: EditorState,
    meta_editor: MetaEditorState,
    preview: Option<PreviewState>,
    transform_item_id: Option<i64>,
    show_settings: bool,
    sync_dir_input: String,
    picking_sync_folder: bool,
    ignored_apps_input: String,
    backup_passphrase: String,
    picking_backup_file: bool,
    max_items_input: String,
    sensitive_ttl_input: String,
    vault_auto_lock_input: String,

    show_vault_panel: bool,
    has_vault: bool,
    vault_unlocked: bool,
    vault_passphrase: String,
    vault_confirm: String,
    save_to_keyring: bool,
    last_activity: Instant,

    creating_tab: bool,
    new_tab_name: String,
    new_tab_encrypted: bool,
    status_banner: Option<String>,
}

impl SecopyApp {
    pub fn boot(data: BootData) -> (Self, Task<Message>) {
        let tabs = data.storage.list_tabs().unwrap_or_default();
        let active_tab = tabs
            .iter()
            .find(|t| t.is_default)
            .or_else(|| tabs.first())
            .cloned();
        let active_tab_id = active_tab.as_ref().map_or(1, |t| t.id);
        let sync_dir_input = active_tab.and_then(|t| t.sync_dir).unwrap_or_default();

        let guard = data.config.build_guard();
        let start_hidden = data.start_hidden || data.config.start_hidden;
        let start_in_quick_search = data.start_in_quick_search;
        let save_to_keyring = data.config.use_os_keyring;
        let has_vault = data.storage.has_vault().unwrap_or(false);
        let vault_unlocked = data.storage.is_vault_unlocked();
        let shortcut_status = data.shortcut.status();
        let shortcut_input =
            HotkeySpec::parse_or_default(&data.config.toggle_shortcut).to_display_string();
        let autostart_enabled = secopy_platform::is_autostart_enabled();
        let ignored_apps_input = data.config.ignored_apps.join(", ");
        let max_items_input = data.config.max_items_per_tab.to_string();
        let sensitive_ttl_input = data.config.sensitive_ttl_seconds.to_string();
        let vault_auto_lock_input = data.config.vault_auto_lock_minutes.to_string();

        let mut app = Self {
            paths: data.paths,
            config: data.config,
            guard,
            detector: SensitiveDetector,
            keyring: KeyringStore::default(),
            storage: data.storage,
            script_engine: data.script_engine,
            clipboard: data.clipboard,
            tray: data.tray,
            shortcut: data.shortcut,
            shortcut_status,
            shortcut_input,
            recording_shortcut: false,
            autostart_enabled,
            bridge: data.bridge,
            _ipc_guard: data.ipc_guard,
            _runtime: data.runtime,
            main_window: None,
            quick_search_window: None,
            focused_window: None,
            quick_search_opened_at: None,
            quick_search_had_focus: false,
            app_logo: iced_image::Handle::from_bytes(APP_ICON_PNG),
            search_input_id: text_input::Id::unique(),
            quick_search_input_id: text_input::Id::unique(),
            quick_search_scroll_id: scrollable::Id::unique(),
            new_tab_input_id: text_input::Id::unique(),
            vault_input_id: text_input::Id::unique(),
            meta_input_id: text_input::Id::unique(),
            tabs,
            active_tab_id,
            items: Vec::new(),
            main_match_snippets: HashMap::new(),
            available_tags: Vec::new(),
            image_thumbs: HashMap::new(),
            revealed_items: HashSet::new(),
            quick_search_query: String::new(),
            quick_search_results: Vec::new(),
            quick_search_selected: 0,
            quick_search_thumbs: HashMap::new(),
            filter: ItemFilter::default(),
            selected_index: 0,
            visible_limit: INITIAL_VISIBLE_ITEMS,
            editor: EditorState::Closed,
            meta_editor: MetaEditorState::Closed,
            preview: None,
            transform_item_id: None,
            show_settings: false,
            sync_dir_input,
            picking_sync_folder: false,
            ignored_apps_input,
            backup_passphrase: String::new(),
            picking_backup_file: false,
            max_items_input,
            sensitive_ttl_input,
            vault_auto_lock_input,
            show_vault_panel: false,
            has_vault,
            vault_unlocked,
            vault_passphrase: String::new(),
            vault_confirm: String::new(),
            save_to_keyring,
            last_activity: Instant::now(),
            creating_tab: false,
            new_tab_name: String::new(),
            new_tab_encrypted: false,
            status_banner: None,
        };

        app.sync_tray();

        let task = if start_in_quick_search {
            info!("Secopy started directly in Quick-Search mode");
            app.open_quick_search_window()
        } else if start_hidden {
            info!("Secopy started hidden in system tray");
            Task::none()
        } else {
            app.open_main_window()
        };

        (app, task)
    }

    pub fn title(&self, window_id: window::Id) -> String {
        if self.quick_search_window == Some(window_id) {
            return format!("{APP_NAME} Quick Search");
        }
        if self.config.monitoring_enabled {
            APP_NAME.to_string()
        } else {
            format!("{APP_NAME} (Paused)")
        }
    }

    pub fn theme(&self, _window: window::Id) -> Theme {
        style::iced_theme(self.config.theme)
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let bg = self.bridge.subscription().map(Message::Background);
        let ui_events = event::listen_with(|ev, status, id| match ev {
            IcedEvent::Window(window::Event::CloseRequested) => {
                Some(Message::WindowCloseRequested(id))
            }
            IcedEvent::Window(window::Event::Focused) => Some(Message::WindowFocused(id)),
            IcedEvent::Window(window::Event::Unfocused) => Some(Message::WindowUnfocused(id)),
            IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                let always_forward = matches!(
                    key.as_ref(),
                    Key::Named(
                        Named::Enter
                            | Named::Escape
                            | Named::ArrowUp
                            | Named::ArrowDown
                            | Named::F2
                    )
                ) || modifiers.control()
                    || modifiers.alt()
                    || modifiers.logo();

                if status == event::Status::Ignored || always_forward {
                    Some(Message::KeyPressed(id, key, modifiers))
                } else {
                    None
                }
            }
            _ => None,
        });
        Subscription::batch([bg, ui_events])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        if !matches!(
            message,
            Message::Background(AppEvent::HousekeepingTick { .. })
        ) {
            self.last_activity = Instant::now();
        }

        match message {
            Message::Background(event) => self.handle_background_event(event),
            Message::WindowCloseRequested(id) => {
                if self.quick_search_window == Some(id) {
                    return self.close_quick_search_window();
                }
                if self.main_window == Some(id) {
                    self.main_window = None;
                    if self.focused_window == Some(id) {
                        self.focused_window = None;
                    }
                    self.release_ui_cache();
                    return window::close(id);
                }
                Task::none()
            }
            Message::WindowOpened(id) => {
                self.main_window = Some(id);
                self.focused_window = Some(id);
                text_input::focus(self.search_input_id.clone())
            }
            Message::WindowFocused(id) => {
                self.focused_window = Some(id);
                if self.quick_search_window == Some(id) {
                    self.quick_search_had_focus = true;
                    return text_input::focus(self.quick_search_input_id.clone());
                }
                Task::none()
            }
            Message::WindowUnfocused(id) => {
                if self.focused_window == Some(id) {
                    self.focused_window = None;
                }
                if self.quick_search_window == Some(id) {
                    let past_grace = self
                        .quick_search_opened_at
                        .is_some_and(|t| t.elapsed() >= QUICK_SEARCH_UNFOCUS_GRACE);
                    if self.quick_search_had_focus && past_grace {
                        return self.close_quick_search_window();
                    }
                }
                Task::none()
            }
            Message::QuickSearchOpened(id) => {
                self.quick_search_window = Some(id);
                self.focused_window = Some(id);
                self.quick_search_opened_at = Some(Instant::now());
                Task::batch([
                    apply_quick_search_opacity(id),
                    window::gain_focus(id),
                    text_input::focus(self.quick_search_input_id.clone()),
                ])
            }
            Message::QuickSearchQueryChanged(q) => {
                self.quick_search_query = q;
                self.quick_search_selected = 0;
                self.refresh_quick_search_results();
                self.snap_quick_search_scroll()
            }
            Message::QuickSearchClearQuery => {
                self.quick_search_query.clear();
                self.quick_search_selected = 0;
                self.refresh_quick_search_results();
                Task::batch([
                    text_input::focus(self.quick_search_input_id.clone()),
                    self.snap_quick_search_scroll(),
                ])
            }
            Message::QuickSearchClearHistory => {
                let target_tab_id = self
                    .storage
                    .default_tab()
                    .map_or(self.active_tab_id, |t| t.id);
                if let Err(err) = self.storage.clear_tab(target_tab_id) {
                    warn!(error = %err, "quick-search clear history failed");
                } else {
                    self.quick_search_thumbs.clear();
                    self.image_thumbs.clear();
                    self.revealed_items.clear();
                    self.quick_search_selected = 0;
                    self.refresh_quick_search_results();
                    if self.main_window.is_some() {
                        self.reload_active_tab();
                    }
                    self.sync_tray();
                }
                Task::batch([
                    text_input::focus(self.quick_search_input_id.clone()),
                    self.snap_quick_search_scroll(),
                ])
            }
            Message::QuickSearchCopyItem(item_id) => self.copy_item_from_quick_search(item_id),
            Message::QuickSearchOpenDashboard => {
                if let Some(selected) = self.quick_search_results.get(self.quick_search_selected) {
                    let tab_id = selected.item.tab_id;
                    if self.tabs.iter().any(|t| t.id == tab_id) {
                        self.active_tab_id = tab_id;
                        self.sync_dir_input = self
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .and_then(|t| t.sync_dir.clone())
                            .unwrap_or_default();
                    }
                }
                if !self.quick_search_query.trim().is_empty() {
                    self.filter.query.clone_from(&self.quick_search_query);
                }
                let close_task = self.close_quick_search_window();
                let open_task = self.open_main_window();
                Task::batch([close_task, open_task])
            }
            Message::ShortcutInputChanged(val) => {
                self.recording_shortcut = false;
                self.shortcut_input = val;
                Task::none()
            }
            Message::ToggleRecordShortcut => {
                self.recording_shortcut = !self.recording_shortcut;
                if self.recording_shortcut {
                    self.status_banner = Some(
                        "Press your desired hotkey combination (e.g. Super+Shift+V), or Esc to cancel."
                            .to_string(),
                    );
                } else {
                    self.status_banner = None;
                }
                Task::none()
            }
            Message::SaveShortcutConfig => {
                self.recording_shortcut = false;
                self.apply_shortcut_input();
                Task::none()
            }
            Message::ResetShortcutConfig => {
                self.recording_shortcut = false;
                self.shortcut_input = DEFAULT_QUICK_SEARCH_SHORTCUT.to_string();
                self.apply_shortcut_input();
                Task::none()
            }
            Message::SearchChanged(q) => {
                self.filter.query = q;
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.reload_active_tab();
                Task::none()
            }
            Message::ClearSearch => {
                self.filter.query.clear();
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.reload_active_tab();
                text_input::focus(self.search_input_id.clone())
            }
            Message::FilterKindChanged(kind) => {
                self.filter.kind = kind;
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.reload_active_tab();
                Task::none()
            }
            Message::ToggleFilterPinned => {
                self.filter.only_pinned = !self.filter.only_pinned;
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.reload_active_tab();
                Task::none()
            }
            Message::FilterTagChanged(tag) => {
                self.filter.tag = tag;
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.reload_active_tab();
                Task::none()
            }
            Message::SelectTab(tab_id) => {
                self.show_settings = false;
                self.active_tab_id = tab_id;
                self.selected_index = 0;
                self.visible_limit = INITIAL_VISIBLE_ITEMS;
                self.filter.tag = None;
                self.editor = EditorState::Closed;
                self.meta_editor = MetaEditorState::Closed;
                self.sync_dir_input = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.sync_dir.clone())
                    .unwrap_or_default();
                self.reload_active_tab();
                Task::none()
            }
            Message::SelectSyncTab(tab_id) => {
                self.active_tab_id = tab_id;
                self.sync_dir_input = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.sync_dir.clone())
                    .unwrap_or_default();
                self.reload_active_tab();
                Task::none()
            }
            Message::ToggleNewTabInput => {
                self.creating_tab = !self.creating_tab;
                self.new_tab_name.clear();
                self.new_tab_encrypted = false;
                if self.creating_tab {
                    text_input::focus(self.new_tab_input_id.clone())
                } else {
                    Task::none()
                }
            }
            Message::NewTabNameChanged(name) => {
                self.new_tab_name = name;
                Task::none()
            }
            Message::ToggleNewTabEncrypted => {
                if !self.new_tab_encrypted && !self.storage.is_vault_unlocked() {
                    self.show_vault_panel = true;
                    self.status_banner = Some(
                        "Unlock or create your Vault before creating an encrypted tab.".to_string(),
                    );
                    return text_input::focus(self.vault_input_id.clone());
                }
                self.new_tab_encrypted = !self.new_tab_encrypted;
                Task::none()
            }
            Message::CreateTabSubmitted => {
                let name = self.new_tab_name.trim().to_string();
                if !name.is_empty() {
                    match self.storage.create_tab_with_options(
                        &name,
                        self.config.max_items_per_tab,
                        self.new_tab_encrypted,
                    ) {
                        Ok(tab) => {
                            self.tabs = self.storage.list_tabs().unwrap_or_default();
                            self.active_tab_id = tab.id;
                            self.sync_dir_input.clear();
                            self.creating_tab = false;
                            self.new_tab_name.clear();
                            self.new_tab_encrypted = false;
                            self.status_banner = None;
                            self.reload_active_tab();
                        }
                        Err(err) => {
                            self.status_banner = Some(format!("Tab error: {err}"));
                        }
                    }
                }
                Task::none()
            }
            Message::DeleteTab(tab_id) => {
                match self.storage.delete_tab(tab_id) {
                    Ok(()) => {
                        self.tabs = self.storage.list_tabs().unwrap_or_default();
                        if self.active_tab_id == tab_id {
                            if let Some(first) = self.tabs.first() {
                                self.active_tab_id = first.id;
                                self.sync_dir_input = first.sync_dir.clone().unwrap_or_default();
                            }
                        }
                        self.reload_active_tab();
                        self.sync_tray();
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Cannot delete tab: {err}"));
                    }
                }
                Task::none()
            }
            Message::SelectItem(idx) => {
                self.selected_index = idx;
                self.transform_item_id = None;
                Task::none()
            }
            Message::CopyItem(item_id) => self.copy_item_with_options(item_id, false, false),
            Message::CopyItemPlainText(item_id) => {
                self.copy_item_with_options(item_id, true, false)
            }
            Message::OpenPreview(item_id) => self.open_item_preview(item_id),
            Message::ClosePreview => {
                self.preview = None;
                Task::none()
            }
            Message::SaveImageRequested(item_id) => {
                let suggested = format!("secopy-image-{item_id}.png");
                Task::perform(
                    secopy_platform::pick_save_file("Save Clipboard Image", suggested),
                    move |path| Message::SaveImageFilePicked(item_id, path),
                )
            }
            Message::SaveImageFilePicked(item_id, chosen) => {
                if let Some(path) = chosen {
                    match self.storage.get_item(item_id) {
                        Ok(Some(item)) => {
                            if let Some((_, bytes)) = item.primary_image() {
                                match std::fs::write(&path, bytes) {
                                    Ok(()) => {
                                        self.status_banner =
                                            Some(format!("Saved image to {}", path.display()));
                                    }
                                    Err(err) => {
                                        self.status_banner =
                                            Some(format!("Failed to save image: {err}"));
                                    }
                                }
                            } else {
                                self.status_banner =
                                    Some("Selected item has no image payload.".to_string());
                            }
                        }
                        Ok(None) => {
                            self.status_banner = Some("Image item no longer exists.".to_string());
                        }
                        Err(err) => {
                            self.status_banner = Some(format!("Read image failed: {err}"));
                        }
                    }
                }
                Task::none()
            }
            Message::ToggleTransformBar(item_id) => {
                if self.transform_item_id == Some(item_id) {
                    self.transform_item_id = None;
                } else {
                    self.transform_item_id = Some(item_id);
                }
                Task::none()
            }
            Message::ApplyTransform(item_id, transform) => {
                self.apply_item_transform(item_id, transform)
            }
            Message::CloseTransformBar => {
                self.transform_item_id = None;
                Task::none()
            }
            Message::DeleteItem(item_id) => {
                if let Err(err) = self.storage.delete_item(item_id) {
                    self.status_banner = Some(format!("Delete failed: {err}"));
                } else {
                    self.image_thumbs.remove(&item_id);
                    self.revealed_items.remove(&item_id);
                    self.reload_active_tab();
                    self.sync_tray();
                }
                Task::none()
            }
            Message::TogglePinItem(item_id) => {
                if let Some(item) = self.items.iter().find(|i| i.id == item_id) {
                    let next = !item.is_pinned;
                    if let Err(err) = self.storage.set_pinned(item_id, next) {
                        self.status_banner = Some(format!("Pin failed: {err}"));
                    } else {
                        self.reload_active_tab();
                    }
                }
                Task::none()
            }
            Message::StartAddTag(item_id) => {
                self.meta_editor = MetaEditorState::AddingTag {
                    item_id,
                    value: String::new(),
                };
                text_input::focus(self.meta_input_id.clone())
            }
            Message::TagInputChanged(val) => {
                if let MetaEditorState::AddingTag { value, .. } = &mut self.meta_editor {
                    *value = val;
                }
                Task::none()
            }
            Message::SubmitAddTag => {
                if let MetaEditorState::AddingTag { item_id, value } = &self.meta_editor {
                    let tag = value.trim().to_string();
                    let id = *item_id;
                    if !tag.is_empty() {
                        if let Err(err) = self.storage.add_tag(id, &tag) {
                            self.status_banner = Some(format!("Tag error: {err}"));
                        }
                    }
                }
                self.meta_editor = MetaEditorState::Closed;
                self.reload_active_tab();
                Task::none()
            }
            Message::RemoveTag(item_id, tag) => {
                let _ = self.storage.remove_tag(item_id, &tag);
                if self
                    .filter
                    .tag
                    .as_deref()
                    .is_some_and(|active| active.eq_ignore_ascii_case(&tag))
                {
                    self.filter.tag = None;
                }
                self.reload_active_tab();
                Task::none()
            }
            Message::StartEditNote(item_id) => {
                let existing = self
                    .items
                    .iter()
                    .find(|i| i.id == item_id)
                    .and_then(|i| i.note.clone())
                    .unwrap_or_default();
                self.meta_editor = MetaEditorState::EditingNote {
                    item_id,
                    value: existing,
                };
                text_input::focus(self.meta_input_id.clone())
            }
            Message::NoteInputChanged(val) => {
                if let MetaEditorState::EditingNote { value, .. } = &mut self.meta_editor {
                    *value = val;
                }
                Task::none()
            }
            Message::SubmitNote => {
                if let MetaEditorState::EditingNote { item_id, value } = &self.meta_editor {
                    let id = *item_id;
                    let note = if value.trim().is_empty() {
                        None
                    } else {
                        Some(value.as_str())
                    };
                    if let Err(err) = self.storage.set_note(id, note) {
                        self.status_banner = Some(format!("Note error: {err}"));
                    }
                }
                self.meta_editor = MetaEditorState::Closed;
                self.reload_active_tab();
                Task::none()
            }
            Message::CancelMetaEditor => {
                self.meta_editor = MetaEditorState::Closed;
                Task::none()
            }
            Message::ToggleRevealItem(item_id) => {
                if !self.revealed_items.remove(&item_id) {
                    self.revealed_items.insert(item_id);
                }
                Task::none()
            }
            Message::MoveItemUp(item_id) => {
                if let Ok(true) = self.storage.move_item_order(item_id, -1) {
                    self.reload_active_tab();
                    self.selected_index = self.selected_index.saturating_sub(1);
                }
                Task::none()
            }
            Message::MoveItemDown(item_id) => {
                if let Ok(true) = self.storage.move_item_order(item_id, 1) {
                    self.reload_active_tab();
                    let max_idx = self.filtered_items().len().saturating_sub(1);
                    self.selected_index = (self.selected_index + 1).min(max_idx);
                }
                Task::none()
            }
            Message::MoveItemToTab(item_id, target_tab_id) => {
                if let Err(err) = self.storage.move_item_to_tab(item_id, target_tab_id) {
                    self.status_banner = Some(format!("Move failed: {err}"));
                } else {
                    self.reload_active_tab();
                    self.sync_tray();
                }
                Task::none()
            }
            Message::StartEditItem(item_id) => {
                match self.storage.get_item(item_id) {
                    Ok(Some(item)) => {
                        if item.is_encrypted && item.formats.is_empty() {
                            self.show_vault_panel = true;
                            self.status_banner = Some(
                                "Unlock the vault before editing encrypted items.".to_string(),
                            );
                            return text_input::focus(self.vault_input_id.clone());
                        }
                        let initial = item.primary_text().unwrap_or_default();
                        self.editor = EditorState::EditingItem {
                            item_id,
                            content: text_editor::Content::with_text(&initial),
                        };
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.status_banner = Some(format!("Read failed: {err}"));
                    }
                }
                Task::none()
            }
            Message::StartNewItem => {
                if self.is_active_tab_locked() {
                    self.show_vault_panel = true;
                    self.status_banner = Some(
                        "Unlock the vault before adding items to an encrypted tab.".to_string(),
                    );
                    return text_input::focus(self.vault_input_id.clone());
                }
                self.editor = EditorState::CreatingNew {
                    content: text_editor::Content::new(),
                };
                Task::none()
            }
            Message::EditorAction(action) => {
                match &mut self.editor {
                    EditorState::EditingItem { content, .. }
                    | EditorState::CreatingNew { content } => content.perform(action),
                    EditorState::Closed => {}
                }
                Task::none()
            }
            Message::SaveEditor => {
                match &self.editor {
                    EditorState::EditingItem { item_id, content } => {
                        let text_val = content.text();
                        if let Err(err) = self.storage.update_item_text(*item_id, &text_val) {
                            self.status_banner = Some(format!("Save failed: {err}"));
                        }
                    }
                    EditorState::CreatingNew { content } => {
                        let text_val = content.text();
                        if !text_val.trim().is_empty() {
                            let payload = ClipboardContent::from_text(text_val);
                            let (is_sensitive, expires_at) =
                                self.classify_sensitivity(&payload, false, None);
                            if let Err(err) = self.storage.insert_or_bump_with_options(
                                self.active_tab_id,
                                &payload,
                                is_sensitive,
                                expires_at,
                            ) {
                                self.status_banner = Some(format!("Add item failed: {err}"));
                            }
                        }
                    }
                    EditorState::Closed => {}
                }
                self.editor = EditorState::Closed;
                self.reload_active_tab();
                self.sync_tray();
                Task::none()
            }
            Message::CancelEditor => {
                self.editor = EditorState::Closed;
                Task::none()
            }
            Message::ToggleMonitoring => {
                self.config.monitoring_enabled = !self.config.monitoring_enabled;
                self.save_config();
                self.sync_tray();
                Task::none()
            }
            Message::ToggleTheme => {
                self.config.theme = match self.config.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::System,
                    ThemeMode::System => ThemeMode::Dark,
                };
                if self.config.theme == ThemeMode::System {
                    system_theme::refresh();
                }
                self.save_config();
                Task::none()
            }
            Message::SetTheme(next) => {
                self.config.theme = next;
                if next == ThemeMode::System {
                    system_theme::refresh();
                }
                self.save_config();
                Task::none()
            }
            Message::ToggleSettings => {
                self.show_settings = !self.show_settings;
                self.recording_shortcut = false;
                if self.show_settings {
                    self.show_vault_panel = false;
                    self.preview = None;
                    self.transform_item_id = None;
                    self.shortcut_status = self.shortcut.status();
                    self.autostart_enabled = secopy_platform::is_autostart_enabled();
                    self.ignored_apps_input = self.config.ignored_apps.join(", ");
                    self.max_items_input = self.config.max_items_per_tab.to_string();
                    self.sensitive_ttl_input = self.config.sensitive_ttl_seconds.to_string();
                    self.vault_auto_lock_input = self.config.vault_auto_lock_minutes.to_string();
                }
                Task::none()
            }
            Message::ToggleHideOnCopy => {
                self.config.hide_on_copy = !self.config.hide_on_copy;
                self.save_config();
                Task::none()
            }
            Message::ToggleAutoPaste => {
                self.config.auto_paste = !self.config.auto_paste;
                self.save_config();
                Task::none()
            }
            Message::ToggleExpandSnippets => {
                self.config.expand_snippets = !self.config.expand_snippets;
                self.save_config();
                Task::none()
            }
            Message::ToggleStartHidden => {
                self.config.start_hidden = !self.config.start_hidden;
                self.save_config();
                Task::none()
            }
            Message::ToggleAutostart => {
                let next = !self.autostart_enabled;
                match secopy_platform::set_autostart_enabled(next) {
                    Ok(()) => {
                        self.autostart_enabled = next;
                        self.status_banner = Some(if next {
                            "Enabled automatic launch on login.".to_string()
                        } else {
                            "Disabled automatic launch on login.".to_string()
                        });
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Autostart error: {err}"));
                    }
                }
                Task::none()
            }
            Message::ToggleIgnoreWhitespace => {
                self.config.ignore_whitespace_only = !self.config.ignore_whitespace_only;
                self.guard = self.config.build_guard();
                self.save_config();
                Task::none()
            }
            Message::ToggleAutoDetectSensitive => {
                self.config.auto_detect_sensitive = !self.config.auto_detect_sensitive;
                self.save_config();
                Task::none()
            }
            Message::ToggleMaskSensitive => {
                self.config.mask_sensitive_items = !self.config.mask_sensitive_items;
                self.save_config();
                Task::none()
            }
            Message::ToggleIgnorePasswordManagers => {
                self.config.ignore_password_managers = !self.config.ignore_password_managers;
                self.guard = self.config.build_guard();
                self.save_config();
                Task::none()
            }
            Message::ToggleUseKeyring => {
                self.config.use_os_keyring = !self.config.use_os_keyring;
                self.save_to_keyring = self.config.use_os_keyring;
                self.save_config();
                Task::none()
            }
            Message::IgnoredAppsInputChanged(val) => {
                self.ignored_apps_input = val;
                Task::none()
            }
            Message::SaveIgnoredApps => {
                self.config.ignored_apps = self
                    .ignored_apps_input
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                self.ignored_apps_input = self.config.ignored_apps.join(", ");
                self.save_config();
                self.status_banner = Some(format!(
                    "Saved {} ignored application rule(s).",
                    self.config.ignored_apps.len()
                ));
                Task::none()
            }
            Message::BackupPassphraseChanged(val) => {
                self.backup_passphrase = val;
                Task::none()
            }
            Message::StartExportBackup => {
                if self.picking_backup_file {
                    return Task::none();
                }
                self.picking_backup_file = true;
                Task::perform(
                    secopy_platform::pick_save_file("Export Secopy Backup", "secopy-backup.json"),
                    Message::ExportBackupPicked,
                )
            }
            Message::ExportBackupPicked(chosen) => {
                self.picking_backup_file = false;
                if let Some(path) = chosen {
                    let pass = if self.backup_passphrase.trim().is_empty() {
                        None
                    } else {
                        Some(self.backup_passphrase.as_str())
                    };
                    match export_backup(&self.storage, &path, pass) {
                        Ok(summary) => {
                            self.backup_passphrase.clear();
                            let kind = if summary.encrypted {
                                "encrypted"
                            } else {
                                "plain JSON"
                            };
                            self.status_banner = Some(format!(
                                "Exported {} item(s) across {} tab(s) ({kind}) to {}.",
                                summary.items,
                                summary.tabs,
                                path.display()
                            ));
                        }
                        Err(err) => {
                            self.status_banner = Some(format!("Export failed: {err}"));
                        }
                    }
                }
                Task::none()
            }
            Message::StartImportBackup => {
                if self.picking_backup_file {
                    return Task::none();
                }
                self.picking_backup_file = true;
                Task::perform(
                    secopy_platform::pick_open_file("Import Secopy Backup"),
                    Message::ImportBackupPicked,
                )
            }
            Message::ImportBackupPicked(chosen) => {
                self.picking_backup_file = false;
                if let Some(path) = chosen {
                    let pass = if self.backup_passphrase.trim().is_empty() {
                        None
                    } else {
                        Some(self.backup_passphrase.as_str())
                    };
                    match import_backup(&self.storage, &path, pass, self.config.max_items_per_tab) {
                        Ok(summary) => {
                            self.backup_passphrase.clear();
                            self.tabs = self.storage.list_tabs().unwrap_or_default();
                            self.reload_active_tab();
                            self.sync_tray();
                            self.status_banner = Some(format!(
                                "Imported {} item(s) across {} tab(s).",
                                summary.items, summary.tabs
                            ));
                        }
                        Err(err) => {
                            self.status_banner = Some(format!(
                                "Import failed (check backup passphrase if encrypted): {err}"
                            ));
                        }
                    }
                }
                Task::none()
            }
            Message::MaxItemsInputChanged(val) => {
                self.max_items_input = val;
                Task::none()
            }
            Message::SensitiveTtlInputChanged(val) => {
                self.sensitive_ttl_input = val;
                Task::none()
            }
            Message::VaultAutoLockInputChanged(val) => {
                self.vault_auto_lock_input = val;
                Task::none()
            }
            Message::SaveNumericSettings => {
                let max_items: usize = match self.max_items_input.trim().parse() {
                    Ok(v) if (10..=10_000).contains(&v) => v,
                    _ => {
                        self.status_banner =
                            Some("Max items per tab must be between 10 and 10000.".to_string());
                        return Task::none();
                    }
                };
                let ttl_secs: u64 = match self.sensitive_ttl_input.trim().parse() {
                    Ok(v) if v <= 86_400 => v,
                    _ => {
                        self.status_banner = Some(
                            "Secret TTL must be between 0 (never) and 86400 seconds.".to_string(),
                        );
                        return Task::none();
                    }
                };
                let lock_mins: u64 = match self.vault_auto_lock_input.trim().parse() {
                    Ok(v) if v <= 1_440 => v,
                    _ => {
                        self.status_banner = Some(
                            "Vault auto-lock must be between 0 (never) and 1440 minutes."
                                .to_string(),
                        );
                        return Task::none();
                    }
                };

                self.config.max_items_per_tab = max_items;
                self.config.sensitive_ttl_seconds = ttl_secs;
                self.config.vault_auto_lock_minutes = lock_mins;
                self.max_items_input = max_items.to_string();
                self.sensitive_ttl_input = ttl_secs.to_string();
                self.vault_auto_lock_input = lock_mins.to_string();
                let _ = self.storage.set_all_tabs_max_items(max_items);
                self.tabs = self.storage.list_tabs().unwrap_or_default();
                self.save_config();
                self.status_banner = Some("Limits & timers updated.".to_string());
                Task::none()
            }
            Message::ClearActiveTab => {
                if let Err(err) = self.storage.clear_tab(self.active_tab_id) {
                    self.status_banner = Some(format!("Clear failed: {err}"));
                } else {
                    self.image_thumbs.clear();
                    self.revealed_items.clear();
                    self.reload_active_tab();
                    self.sync_tray();
                    let kept_pinned = self.items.iter().filter(|i| i.is_pinned).count();
                    if kept_pinned > 0 {
                        self.status_banner = Some(format!(
                            "Cleared unpinned items ({kept_pinned} pinned item(s) kept)."
                        ));
                    }
                }
                Task::none()
            }
            Message::SyncDirInputChanged(val) => {
                self.sync_dir_input = val;
                Task::none()
            }
            Message::BrowseSyncFolder => {
                if self.picking_sync_folder {
                    return Task::none();
                }
                self.picking_sync_folder = true;
                let trimmed = self.sync_dir_input.trim();
                let initial = if trimmed.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(trimmed))
                };
                Task::perform(
                    secopy_platform::pick_directory(initial),
                    Message::SyncFolderPicked,
                )
            }
            Message::SyncFolderPicked(chosen) => {
                self.picking_sync_folder = false;
                if let Some(dir) = chosen {
                    let path_str = dir.to_string_lossy().into_owned();
                    self.sync_dir_input.clone_from(&path_str);
                    match self
                        .storage
                        .set_tab_sync_dir(self.active_tab_id, Some(&path_str))
                    {
                        Ok(()) => {
                            self.tabs = self.storage.list_tabs().unwrap_or_default();
                            self.run_active_tab_sync();
                        }
                        Err(err) => {
                            self.status_banner = Some(format!("Sync config error: {err}"));
                        }
                    }
                }
                Task::none()
            }
            Message::SaveSyncDirAndSync => {
                let dir = self.sync_dir_input.trim().to_string();
                let dir_opt = if dir.is_empty() {
                    None
                } else {
                    Some(dir.as_str())
                };
                match self.storage.set_tab_sync_dir(self.active_tab_id, dir_opt) {
                    Ok(()) => {
                        self.tabs = self.storage.list_tabs().unwrap_or_default();
                        if dir_opt.is_some() {
                            self.run_active_tab_sync();
                        } else {
                            self.status_banner =
                                Some("Folder sync cleared for this tab.".to_string());
                        }
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Sync config error: {err}"));
                    }
                }
                Task::none()
            }
            Message::SyncActiveTabNow => {
                self.run_active_tab_sync();
                Task::none()
            }
            Message::ClearSyncDir => {
                self.sync_dir_input.clear();
                let _ = self.storage.set_tab_sync_dir(self.active_tab_id, None);
                self.tabs = self.storage.list_tabs().unwrap_or_default();
                self.status_banner = Some("Folder sync disabled for active tab.".to_string());
                Task::none()
            }
            Message::ReloadScripts => {
                self.script_engine = ScriptEngine::load_from_dir(&self.paths.scripts_dir());
                let count = self.script_engine.loaded_script_names().len();
                self.status_banner = Some(format!("Loaded {count} Rhai automation script(s)."));
                Task::none()
            }
            Message::ToggleVaultPanel => {
                self.show_vault_panel = !self.show_vault_panel;
                if self.show_vault_panel {
                    self.show_settings = false;
                }
                self.vault_passphrase.clear();
                self.vault_confirm.clear();
                if self.show_vault_panel {
                    text_input::focus(self.vault_input_id.clone())
                } else {
                    Task::none()
                }
            }
            Message::VaultPassphraseChanged(val) => {
                self.vault_passphrase = val;
                Task::none()
            }
            Message::VaultConfirmChanged(val) => {
                self.vault_confirm = val;
                Task::none()
            }
            Message::ToggleSaveToKeyring => {
                self.save_to_keyring = !self.save_to_keyring;
                Task::none()
            }
            Message::SubmitVaultPassphrase => {
                self.handle_vault_submit();
                Task::none()
            }
            Message::LockVaultNow => {
                self.lock_vault_state("Vault locked and keys wiped from memory.");
                Task::none()
            }
            Message::ForgetKeyringPassphrase => {
                match self.keyring.delete_passphrase() {
                    Ok(()) => {
                        self.status_banner =
                            Some("Removed stored vault passphrase from OS keyring.".to_string());
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Keyring error: {err}"));
                    }
                }
                Task::none()
            }
            Message::DismissBanner => {
                self.status_banner = None;
                Task::none()
            }
            Message::LoadMoreItems => {
                self.visible_limit = self.visible_limit.saturating_add(VISIBLE_ITEMS_STEP);
                self.ensure_visible_thumbnails();
                Task::none()
            }
            Message::KeyPressed(win_id, key, modifiers) => {
                self.handle_key_press(win_id, &key, modifiers)
            }
        }
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        let mode = self.config.theme;
        let p = style::palette(mode);

        if self.quick_search_window == Some(window_id) {
            return self.view_quick_search(&p);
        }

        let header = self.view_header(&p);
        let tab_bar = self.view_tab_bar(&p);

        let mut body = Column::new()
            .spacing(10)
            .padding([14, 16])
            .push(header)
            .push(tab_bar);

        if !self.show_settings {
            let filtered_count = self.filtered_items().len();
            body = body.push(self.view_filter_bar(&p, filtered_count));
        }

        if let Some(banner) = &self.status_banner {
            body = body.push(
                container(
                    row![
                        text(banner).size(12).color(p.warning).width(Length::Fill),
                        icon_btn(
                            mode,
                            Icon::X,
                            "Dismiss",
                            IconTone::Ghost,
                            13.0,
                            Message::DismissBanner
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .width(Length::Fill)
                .style(style::pill_badge(p.warning)),
            );
        }

        if self.clipboard.backend_name() == "noop" {
            body = body.push(
                container(
                    text("Clipboard monitoring inactive — enable assets/gnome-extension on GNOME Wayland.")
                        .size(12)
                        .color(p.warning),
                )
                .padding([7, 12])
                .width(Length::Fill)
                .style(style::pill_badge(p.warning)),
            );
        }

        if self.show_settings {
            body = body.push(self.view_settings_panel(&p));
        } else if self.preview.is_some() {
            body = body.push(self.view_preview_panel(&p));
        } else {
            let filtered = self.filtered_items();

            if self.show_vault_panel {
                body = body.push(self.view_vault_panel(&p));
            }

            if !matches!(self.meta_editor, MetaEditorState::Closed) {
                body = body.push(self.view_meta_editor_panel(&p));
            }

            if !matches!(self.editor, EditorState::Closed) {
                body = body.push(self.view_editor_panel(&p));
            }

            if let Some(transform_id) = self.transform_item_id {
                body = body.push(self.view_transform_bar(&p, transform_id));
            }

            if self.is_active_tab_locked() {
                body = body.push(self.view_locked_tab_placeholder(&p));
            } else {
                body = body.push(self.view_item_list(&p, &filtered));
            }

            body = body.push(Self::view_footer(mode, &p));
        }

        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::root_container(mode))
            .into()
    }

    fn view_header(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let has_vault = self.has_vault;
        let vault_unlocked = self.vault_unlocked;

        let (vault_icon, vault_tip, vault_tone) = if vault_unlocked {
            (
                Icon::LockOpen,
                "Vault unlocked (click to manage)",
                IconTone::Active,
            )
        } else if has_vault {
            (
                Icon::Lock,
                "Vault locked (click to unlock)",
                IconTone::Warning,
            )
        } else {
            (Icon::Lock, "Set up encrypted Vault", IconTone::Ghost)
        };

        let (mon_icon, mon_tip, mon_tone) = if self.config.monitoring_enabled {
            (
                Icon::Pause,
                "Monitoring active (click to pause)",
                IconTone::Active,
            )
        } else {
            (
                Icon::Play,
                "Monitoring paused (click to resume)",
                IconTone::Warning,
            )
        };

        let (theme_icon, theme_tip) = match mode {
            ThemeMode::Dark => (Icon::Sun, "Theme: Dark (click for Light)"),
            ThemeMode::Light => (Icon::Monitor, "Theme: Light (click for System Accent)"),
            ThemeMode::System => (Icon::Moon, "Theme: System Accent (click for Dark)"),
        };

        let mut search_row = row![
            glyph(Icon::Search, 15.0, p.text_muted),
            text_input("Search history, tags, notes…", &self.filter.query)
                .id(self.search_input_id.clone())
                .on_input(Message::SearchChanged)
                .padding([6, 4])
                .size(13)
                .style(style::borderless_input(mode))
                .width(Length::Fill),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if !self.filter.query.is_empty() {
            search_row = search_row.push(icon_btn(
                mode,
                Icon::X,
                "Clear search",
                IconTone::Ghost,
                13.0,
                Message::ClearSearch,
            ));
        }

        let search_box = container(search_row)
            .padding([3, 10])
            .width(Length::Fill)
            .style(style::search_box_container(mode));

        row![
            iced_image(self.app_logo.clone())
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0)),
            search_box,
            icon_btn(
                mode,
                vault_icon,
                vault_tip,
                vault_tone,
                16.0,
                Message::ToggleVaultPanel
            ),
            icon_btn(
                mode,
                mon_icon,
                mon_tip,
                mon_tone,
                16.0,
                Message::ToggleMonitoring
            ),
            icon_btn(
                mode,
                Icon::Plus,
                "New text item",
                IconTone::Ghost,
                16.0,
                Message::StartNewItem
            ),
            icon_btn(
                mode,
                theme_icon,
                theme_tip,
                IconTone::Ghost,
                16.0,
                Message::ToggleTheme
            ),
            icon_btn(
                mode,
                Icon::Settings,
                "Settings, Folder Sync & Scripts",
                if self.show_settings {
                    IconTone::Active
                } else {
                    IconTone::Ghost
                },
                16.0,
                Message::ToggleSettings,
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    }

    fn view_tab_bar(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let mut tabs_row = Row::new().spacing(4).align_y(Alignment::Center);

        for tab in &self.tabs {
            let active = !self.show_settings && tab.id == self.active_tab_id;
            let fg = if active { p.accent } else { p.text_muted };

            let mut tab_content = Row::new().spacing(5).align_y(Alignment::Center);
            if tab.is_encrypted {
                tab_content = tab_content.push(glyph(
                    if self.vault_unlocked {
                        Icon::LockOpen
                    } else {
                        Icon::Lock
                    },
                    12.0,
                    fg,
                ));
            }
            if tab.sync_dir.is_some() {
                tab_content = tab_content.push(glyph(Icon::FolderSync, 12.0, fg));
            }
            tab_content = tab_content.push(text(&tab.name).size(12.5));

            tabs_row = tabs_row.push(
                button(tab_content)
                    .padding([5, 11])
                    .style(style::tab_pill(mode, active))
                    .on_press(Message::SelectTab(tab.id)),
            );

            if active && !tab.is_default {
                tabs_row = tabs_row.push(icon_btn(
                    mode,
                    Icon::X,
                    "Delete tab",
                    IconTone::Danger,
                    12.0,
                    Message::DeleteTab(tab.id),
                ));
            }
        }

        if self.creating_tab {
            tabs_row = tabs_row
                .push(
                    text_input("Tab name…", &self.new_tab_name)
                        .id(self.new_tab_input_id.clone())
                        .on_input(Message::NewTabNameChanged)
                        .on_submit(Message::CreateTabSubmitted)
                        .padding([4, 8])
                        .size(12)
                        .style(style::modern_input(mode))
                        .width(Length::Fixed(120.0)),
                )
                .push(icon_btn(
                    mode,
                    if self.new_tab_encrypted {
                        Icon::Lock
                    } else {
                        Icon::LockOpen
                    },
                    if self.new_tab_encrypted {
                        "Encrypted tab: ON"
                    } else {
                        "Encrypted tab: OFF"
                    },
                    if self.new_tab_encrypted {
                        IconTone::Active
                    } else {
                        IconTone::Ghost
                    },
                    13.0,
                    Message::ToggleNewTabEncrypted,
                ))
                .push(icon_btn(
                    mode,
                    Icon::Check,
                    "Create tab",
                    IconTone::Accent,
                    13.0,
                    Message::CreateTabSubmitted,
                ))
                .push(icon_btn(
                    mode,
                    Icon::X,
                    "Cancel",
                    IconTone::Ghost,
                    13.0,
                    Message::ToggleNewTabInput,
                ));
        } else {
            tabs_row = tabs_row.push(icon_btn(
                mode,
                Icon::Plus,
                "New tab",
                IconTone::Ghost,
                14.0,
                Message::ToggleNewTabInput,
            ));
        }

        if self.show_settings {
            let settings_tab_content = row![
                glyph(Icon::Settings, 12.0, p.accent),
                text("Settings").size(12.5),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            tabs_row = tabs_row
                .push(
                    button(settings_tab_content)
                        .padding([5, 11])
                        .style(style::tab_pill(mode, true))
                        .on_press(Message::ToggleSettings),
                )
                .push(icon_btn(
                    mode,
                    Icon::X,
                    "Close Settings tab (Esc)",
                    IconTone::Ghost,
                    12.0,
                    Message::ToggleSettings,
                ));
        }

        tabs_row = tabs_row.push(horizontal_space());
        if !self.show_settings {
            tabs_row = tabs_row.push(icon_btn(
                mode,
                Icon::Flame,
                "Clear unpinned items in tab",
                IconTone::Danger,
                17.0,
                Message::ClearActiveTab,
            ));
        }

        container(tabs_row).width(Length::Fill).into()
    }

    fn view_filter_bar(&self, p: &style::Palette, visible_count: usize) -> Element<'_, Message> {
        let mode = self.config.theme;
        let kind_btn = |icon: Icon, tip: &'static str, kind: Option<ContentKind>| {
            let active = self.filter.kind == kind;
            icon_btn(
                mode,
                icon,
                tip,
                if active {
                    IconTone::Active
                } else {
                    IconTone::Ghost
                },
                14.0,
                Message::FilterKindChanged(kind),
            )
        };

        let mut bar = Row::new()
            .spacing(4)
            .align_y(Alignment::Center)
            .push(kind_btn(Icon::Layers, "All items", None))
            .push(kind_btn(
                Icon::FileText,
                "Text items",
                Some(ContentKind::Text),
            ))
            .push(kind_btn(
                Icon::Image,
                "Image items",
                Some(ContentKind::Image),
            ))
            .push(kind_btn(Icon::Code, "HTML items", Some(ContentKind::Html)))
            .push(icon_btn(
                mode,
                Icon::Pin,
                "Pinned items only",
                if self.filter.only_pinned {
                    IconTone::Active
                } else {
                    IconTone::Ghost
                },
                14.0,
                Message::ToggleFilterPinned,
            ));

        for tag in self.available_tags.iter().take(6) {
            let active = self
                .filter
                .tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(tag));
            let next = if active { None } else { Some(tag.clone()) };
            bar = bar.push(
                button(text(format!("#{tag}")).size(11))
                    .padding([3, 9])
                    .style(style::tag_chip(mode, active))
                    .on_press(Message::FilterTagChanged(next)),
            );
        }

        bar = bar.push(horizontal_space()).push(
            text(format!("{visible_count}"))
                .size(11)
                .color(p.text_muted),
        );

        bar.into()
    }

    fn view_meta_editor_panel(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let (icon, placeholder, val, on_change, on_submit) = match &self.meta_editor {
            MetaEditorState::AddingTag { value, .. } => (
                Icon::Tag,
                "Add tag (e.g. work, rust, url)…",
                value.as_str(),
                Message::TagInputChanged as fn(String) -> Message,
                Message::SubmitAddTag,
            ),
            MetaEditorState::EditingNote { value, .. } => (
                Icon::StickyNote,
                "Write a note (leave empty to clear)…",
                value.as_str(),
                Message::NoteInputChanged as fn(String) -> Message,
                Message::SubmitNote,
            ),
            MetaEditorState::Closed => return row![].into(),
        };

        let content = row![
            glyph(icon, 15.0, p.accent),
            text_input(placeholder, val)
                .id(self.meta_input_id.clone())
                .on_input(on_change)
                .on_submit(on_submit.clone())
                .padding([6, 10])
                .size(13)
                .style(style::modern_input(mode))
                .width(Length::Fill),
            icon_btn(mode, Icon::Check, "Save", IconTone::Accent, 14.0, on_submit),
            icon_btn(
                mode,
                Icon::X,
                "Cancel (Esc)",
                IconTone::Ghost,
                14.0,
                Message::CancelMetaEditor
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        container(content)
            .padding([10, 12])
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_vault_panel(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let has_vault = self.has_vault;
        let is_unlocked = self.vault_unlocked;

        let title = if is_unlocked {
            "Vault Unlocked · AES-256-GCM + Argon2id"
        } else if has_vault {
            "Unlock Encrypted Vault"
        } else {
            "Initialize Encrypted Vault"
        };

        let mut panel = Column::new().spacing(10).push(
            row![
                glyph(
                    if is_unlocked {
                        Icon::LockOpen
                    } else {
                        Icon::Lock
                    },
                    15.0,
                    p.accent,
                ),
                text(title).size(13).color(p.text_primary),
                horizontal_space(),
                icon_btn(
                    mode,
                    Icon::X,
                    "Close",
                    IconTone::Ghost,
                    14.0,
                    Message::ToggleVaultPanel
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );

        if is_unlocked {
            panel = panel.push(
                row![
                    text_input("New passphrase…", &self.vault_passphrase)
                        .id(self.vault_input_id.clone())
                        .secure(true)
                        .on_input(Message::VaultPassphraseChanged)
                        .padding([6, 10])
                        .size(12.5)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                    text_input("Confirm…", &self.vault_confirm)
                        .secure(true)
                        .on_input(Message::VaultConfirmChanged)
                        .on_submit(Message::SubmitVaultPassphrase)
                        .padding([6, 10])
                        .size(12.5)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                    icon_btn(
                        mode,
                        Icon::Check,
                        "Change master passphrase",
                        IconTone::Accent,
                        14.0,
                        Message::SubmitVaultPassphrase,
                    ),
                    icon_btn(
                        mode,
                        Icon::Key,
                        "Forget passphrase in OS keyring",
                        IconTone::Ghost,
                        14.0,
                        Message::ForgetKeyringPassphrase,
                    ),
                    icon_btn(
                        mode,
                        Icon::Lock,
                        "Lock Vault now & wipe RAM",
                        IconTone::Danger,
                        14.0,
                        Message::LockVaultNow,
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        } else {
            let mut inputs = row![text_input("Master passphrase…", &self.vault_passphrase)
                .id(self.vault_input_id.clone())
                .secure(true)
                .on_input(Message::VaultPassphraseChanged)
                .on_submit(Message::SubmitVaultPassphrase)
                .padding([6, 10])
                .size(12.5)
                .style(style::modern_input(mode))
                .width(Length::Fill),]
            .spacing(6)
            .align_y(Alignment::Center);

            if !has_vault {
                inputs = inputs.push(
                    text_input("Confirm passphrase…", &self.vault_confirm)
                        .secure(true)
                        .on_input(Message::VaultConfirmChanged)
                        .on_submit(Message::SubmitVaultPassphrase)
                        .padding([6, 10])
                        .size(12.5)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                );
            }

            inputs = inputs
                .push(icon_btn(
                    mode,
                    Icon::Key,
                    if self.save_to_keyring {
                        "Save passphrase to OS keyring: ON"
                    } else {
                        "Save passphrase to OS keyring: OFF"
                    },
                    if self.save_to_keyring {
                        IconTone::Active
                    } else {
                        IconTone::Ghost
                    },
                    14.0,
                    Message::ToggleSaveToKeyring,
                ))
                .push(icon_btn(
                    mode,
                    if has_vault {
                        Icon::LockOpen
                    } else {
                        Icon::Check
                    },
                    if has_vault {
                        "Unlock Vault"
                    } else {
                        "Create Vault"
                    },
                    IconTone::Accent,
                    14.0,
                    Message::SubmitVaultPassphrase,
                ));

            panel = panel.push(inputs);
        }

        container(panel)
            .padding([12, 14])
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_locked_tab_placeholder(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let box_content = column![
            glyph(Icon::Lock, 32.0, p.warning),
            text("Encrypted Vault Locked")
                .size(15)
                .color(p.text_primary),
            text("Items in this tab are encrypted at rest with AES-256-GCM.")
                .size(12.5)
                .color(p.text_muted),
            icon_btn(
                mode,
                Icon::LockOpen,
                "Unlock Vault",
                IconTone::Accent,
                18.0,
                Message::ToggleVaultPanel,
            ),
        ]
        .spacing(10)
        .align_x(Alignment::Center);

        container(box_content)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
    }

    fn view_settings_panel(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let scripts = self.script_engine.loaded_script_names();
        let scripts_label = if scripts.is_empty() {
            format!("None · {}", self.paths.scripts_dir().display())
        } else {
            format!("{} loaded: {}", scripts.len(), scripts.join(", "))
        };

        let active_tab = self.tabs.iter().find(|t| t.id == self.active_tab_id);
        let active_tab_name = active_tab.map_or("Active Tab", |t| t.name.as_str());
        let active_is_encrypted = active_tab.is_some_and(|t| t.is_encrypted);

        let toggle_chip =
            |icon: Icon, label: &'static str, active: bool, msg: Message| -> Element<'_, Message> {
                let fg = if active { p.accent } else { p.text_muted };
                button(
                    row![
                        glyph(icon, 13.0, fg),
                        text(label).size(11.5),
                        text(if active { "ON" } else { "OFF" })
                            .size(10)
                            .color(if active { p.accent } else { p.text_muted }),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([5, 10])
                .style(style::setting_toggle_chip(mode, active))
                .on_press(msg)
                .into()
            };

        let divider = || -> Element<'_, Message> {
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fixed(1.0))
                .style(style::section_divider(mode))
                .into()
        };

        let header = row![
            glyph(Icon::Settings, 15.0, p.accent),
            text("Settings").size(13.5).color(p.text_primary),
            container(text(self.clipboard.backend_name()).size(10.5))
                .padding([2, 8])
                .style(style::pill_badge(p.info)),
            horizontal_space(),
            icon_btn(
                mode,
                Icon::X,
                "Close Settings (Esc)",
                IconTone::Ghost,
                14.0,
                Message::ToggleSettings
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let sys_accent = system_theme::current();
        let system_label = format!(
            "System ({} · {})",
            if sys_accent.is_dark { "Dark" } else { "Light" },
            sys_accent.hex_accent(),
        );
        let theme_chip =
            |icon: Icon, label: String, active: bool, msg: Message| -> Element<'_, Message> {
                let fg = if active { p.accent } else { p.text_muted };
                button(
                    row![glyph(icon, 13.0, fg), text(label).size(11.5)]
                        .spacing(6)
                        .align_y(Alignment::Center),
                )
                .padding([5, 11])
                .style(style::setting_toggle_chip(mode, active))
                .on_press(msg)
                .into()
            };

        // 1. General & History Limits
        let general_section = column![
            text("Appearance").size(11.5).color(p.text_secondary),
            row![
                theme_chip(
                    Icon::Moon,
                    "Dark".to_string(),
                    mode == ThemeMode::Dark,
                    Message::SetTheme(ThemeMode::Dark),
                ),
                theme_chip(
                    Icon::Sun,
                    "Light".to_string(),
                    mode == ThemeMode::Light,
                    Message::SetTheme(ThemeMode::Light),
                ),
                theme_chip(
                    Icon::Monitor,
                    system_label,
                    mode == ThemeMode::System,
                    Message::SetTheme(ThemeMode::System),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text("General & History").size(11.5).color(p.text_secondary),
            row![
                toggle_chip(
                    Icon::EyeOff,
                    "Hide on copy",
                    self.config.hide_on_copy,
                    Message::ToggleHideOnCopy,
                ),
                toggle_chip(
                    Icon::Copy,
                    "Auto-paste",
                    self.config.auto_paste,
                    Message::ToggleAutoPaste,
                ),
                toggle_chip(
                    Icon::Wand,
                    "Expand {{snippets}}",
                    self.config.expand_snippets,
                    Message::ToggleExpandSnippets,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            row![
                toggle_chip(
                    Icon::Play,
                    "Start in tray",
                    self.config.start_hidden,
                    Message::ToggleStartHidden,
                ),
                toggle_chip(
                    Icon::ExternalLink,
                    "Launch on login",
                    self.autostart_enabled,
                    Message::ToggleAutostart,
                ),
                toggle_chip(
                    Icon::FileText,
                    "Ignore blank",
                    self.config.ignore_whitespace_only,
                    Message::ToggleIgnoreWhitespace,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            row![
                column![
                    text("Max items / tab").size(10.5).color(p.text_muted),
                    text_input("500", &self.max_items_input)
                        .on_input(Message::MaxItemsInputChanged)
                        .on_submit(Message::SaveNumericSettings)
                        .padding([5, 8])
                        .size(12)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                ]
                .spacing(3)
                .width(Length::Fill),
                column![
                    text("Secret TTL (sec)").size(10.5).color(p.text_muted),
                    text_input("120", &self.sensitive_ttl_input)
                        .on_input(Message::SensitiveTtlInputChanged)
                        .on_submit(Message::SaveNumericSettings)
                        .padding([5, 8])
                        .size(12)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                ]
                .spacing(3)
                .width(Length::Fill),
                column![
                    text("Vault lock (min)").size(10.5).color(p.text_muted),
                    text_input("15", &self.vault_auto_lock_input)
                        .on_input(Message::VaultAutoLockInputChanged)
                        .on_submit(Message::SaveNumericSettings)
                        .padding([5, 8])
                        .size(12)
                        .style(style::modern_input(mode))
                        .width(Length::Fill),
                ]
                .spacing(3)
                .width(Length::Fill),
                icon_btn(
                    mode,
                    Icon::Check,
                    "Save limits & timers",
                    IconTone::Accent,
                    13.0,
                    Message::SaveNumericSettings,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::End),
        ]
        .spacing(7);

        // 2. Global Quick-Search Hotkey
        let hotkey_placeholder = if self.recording_shortcut {
            "Press hotkey combination now (Esc to cancel)…"
        } else {
            "Super+Shift+V"
        };
        let hotkey_section = column![
            row![
                text("Quick-Search Hotkey")
                    .size(11.5)
                    .color(p.text_secondary),
                horizontal_space(),
                container(
                    text(if self.shortcut_status.active {
                        format!("Active · {}", self.shortcut_status.backend)
                    } else {
                        format!("Manual · {}", self.shortcut_status.backend)
                    })
                    .size(10.5)
                )
                .padding([2, 8])
                .style(style::pill_badge(if self.shortcut_status.active {
                    p.accent
                } else {
                    p.warning
                })),
            ]
            .align_y(Alignment::Center),
            row![
                glyph(Icon::Keyboard, 14.0, p.text_muted),
                text_input(
                    hotkey_placeholder,
                    if self.recording_shortcut {
                        ""
                    } else {
                        &self.shortcut_input
                    }
                )
                .on_input(Message::ShortcutInputChanged)
                .on_submit(Message::SaveShortcutConfig)
                .padding([5, 9])
                .size(12)
                .style(style::modern_input(mode))
                .width(Length::Fill),
                icon_btn(
                    mode,
                    Icon::CircleDot,
                    if self.recording_shortcut {
                        "Recording… press any modifier + key (Esc to cancel)"
                    } else {
                        "Record hotkey from keyboard"
                    },
                    if self.recording_shortcut {
                        IconTone::Danger
                    } else {
                        IconTone::Ghost
                    },
                    14.0,
                    Message::ToggleRecordShortcut,
                ),
                icon_btn(
                    mode,
                    Icon::Check,
                    "Save & apply Quick-Search hotkey",
                    IconTone::Accent,
                    13.0,
                    Message::SaveShortcutConfig,
                ),
                icon_btn(
                    mode,
                    Icon::Refresh,
                    "Reset hotkey to default (Super+Shift+V)",
                    IconTone::Ghost,
                    13.0,
                    Message::ResetShortcutConfig,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        // 3. Security & Privacy
        let security_section = column![
            text("Security & Privacy")
                .size(11.5)
                .color(p.text_secondary),
            row![
                toggle_chip(
                    Icon::Shield,
                    "Auto-detect",
                    self.config.auto_detect_sensitive,
                    Message::ToggleAutoDetectSensitive,
                ),
                toggle_chip(
                    Icon::Eye,
                    "Mask secrets",
                    self.config.mask_sensitive_items,
                    Message::ToggleMaskSensitive,
                ),
                toggle_chip(
                    Icon::Lock,
                    "Password hints",
                    self.config.ignore_password_managers,
                    Message::ToggleIgnorePasswordManagers,
                ),
                toggle_chip(
                    Icon::Key,
                    "OS Keyring",
                    self.config.use_os_keyring,
                    Message::ToggleUseKeyring,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            row![
                text("Ignored apps").size(11).color(p.text_muted),
                text_input("keepassxc, bitwarden, 1password…", &self.ignored_apps_input)
                    .on_input(Message::IgnoredAppsInputChanged)
                    .on_submit(Message::SaveIgnoredApps)
                    .padding([5, 9])
                    .size(12)
                    .style(style::modern_input(mode))
                    .width(Length::Fill),
                icon_btn(
                    mode,
                    Icon::Check,
                    "Save ignored applications list",
                    IconTone::Accent,
                    13.0,
                    Message::SaveIgnoredApps,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(7);

        // 4. Folder Sync (Active Tab)
        let sync_body: Element<'_, Message> = if active_is_encrypted {
            text("Folder Sync is disabled on encrypted tabs to prevent plaintext leakage.")
                .size(11.5)
                .color(p.warning)
                .into()
        } else {
            row![
                glyph(Icon::FolderSync, 14.0, p.text_muted),
                text_input("Select or enter sync folder path…", &self.sync_dir_input)
                    .on_input(Message::SyncDirInputChanged)
                    .on_submit(Message::SaveSyncDirAndSync)
                    .padding([5, 9])
                    .size(12)
                    .style(style::modern_input(mode))
                    .width(Length::Fill),
                icon_btn(
                    mode,
                    Icon::FolderOpen,
                    if self.picking_sync_folder {
                        "Opening folder picker…"
                    } else {
                        "Browse folder…"
                    },
                    if self.picking_sync_folder {
                        IconTone::Active
                    } else {
                        IconTone::Ghost
                    },
                    14.0,
                    Message::BrowseSyncFolder,
                ),
                icon_btn(
                    mode,
                    Icon::Check,
                    "Save path & sync now",
                    IconTone::Accent,
                    13.0,
                    Message::SaveSyncDirAndSync,
                ),
                icon_btn(
                    mode,
                    Icon::Refresh,
                    "Sync active tab now",
                    IconTone::Ghost,
                    13.0,
                    Message::SyncActiveTabNow,
                ),
                icon_btn(
                    mode,
                    Icon::Trash,
                    "Disable folder sync",
                    IconTone::Danger,
                    13.0,
                    Message::ClearSyncDir,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        };

        let mut sync_tabs_row = Row::new().spacing(4).align_y(Alignment::Center);
        for tab in &self.tabs {
            let is_selected = tab.id == self.active_tab_id;
            sync_tabs_row = sync_tabs_row.push(
                button(text(&tab.name).size(11))
                    .padding([3, 9])
                    .style(style::tab_pill(mode, is_selected))
                    .on_press(Message::SelectSyncTab(tab.id)),
            );
        }

        let sync_section = column![
            row![
                text(format!("Folder Sync · {active_tab_name}"))
                    .size(11.5)
                    .color(p.text_secondary),
                horizontal_space(),
                sync_tabs_row,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            sync_body,
        ]
        .spacing(6);

        // 5. Backup & Restore
        let backup_section = column![
            text("Backup & Restore").size(11.5).color(p.text_secondary),
            row![
                glyph(Icon::Key, 14.0, p.text_muted),
                text_input(
                    "Optional passphrase (leave empty for plain JSON)…",
                    &self.backup_passphrase
                )
                .secure(true)
                .on_input(Message::BackupPassphraseChanged)
                .padding([5, 9])
                .size(12)
                .style(style::modern_input(mode))
                .width(Length::Fill),
                icon_btn(
                    mode,
                    Icon::Download,
                    "Export backup archive…",
                    IconTone::Accent,
                    14.0,
                    Message::StartExportBackup,
                ),
                icon_btn(
                    mode,
                    Icon::Upload,
                    "Import backup archive…",
                    IconTone::Ghost,
                    14.0,
                    Message::StartImportBackup,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        // 6. Automation (Rhai Scripts)
        let scripts_section = row![
            column![
                text("Rhai Automation").size(11.5).color(p.text_secondary),
                text(scripts_label).size(11).color(p.text_muted),
            ]
            .spacing(2)
            .width(Length::Fill),
            icon_btn(
                mode,
                Icon::Refresh,
                "Reload Rhai automation scripts",
                IconTone::Ghost,
                13.0,
                Message::ReloadScripts,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let sections = column![
            general_section,
            divider(),
            hotkey_section,
            divider(),
            security_section,
            divider(),
            sync_section,
            divider(),
            backup_section,
            divider(),
            scripts_section,
        ]
        .spacing(12)
        .padding([2, 4]);

        let panel = column![
            header,
            divider(),
            scrollable(sections)
                .height(Length::Fill)
                .width(Length::Fill),
        ]
        .spacing(10)
        .height(Length::Fill);

        container(panel)
            .padding([14, 16])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_editor_panel(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let (title, content) = match &self.editor {
            EditorState::EditingItem { content, .. } => ("Edit Item", content),
            EditorState::CreatingNew { content } => ("New Text Item", content),
            EditorState::Closed => return column![].into(),
        };

        let editor_widget = text_editor(content)
            .on_action(Message::EditorAction)
            .height(Length::Fixed(128.0));

        let panel = column![
            row![
                glyph(Icon::Pencil, 14.0, p.accent),
                text(title).size(13).color(p.text_primary),
                horizontal_space(),
                icon_btn(
                    mode,
                    Icon::X,
                    "Cancel (Esc)",
                    IconTone::Ghost,
                    14.0,
                    Message::CancelEditor
                ),
                icon_btn(
                    mode,
                    Icon::Check,
                    "Save item",
                    IconTone::Accent,
                    14.0,
                    Message::SaveEditor
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            editor_widget,
        ]
        .spacing(8);

        container(panel)
            .padding([12, 14])
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_preview_panel(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let Some(preview) = &self.preview else {
            return column![].into();
        };
        let item = &preview.item;

        let mut header = row![
            glyph(Icon::Maximize, 15.0, p.accent),
            text(format!(
                "Preview · {} · {}",
                item.kind.badge_label(),
                format_byte_size(item.byte_size)
            ))
            .size(13)
            .color(p.text_primary),
            horizontal_space(),
            icon_btn(
                mode,
                Icon::Copy,
                "Copy item (Enter)",
                IconTone::Accent,
                14.0,
                Message::CopyItem(item.id),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if item.kind == ContentKind::Image {
            header = header.push(icon_btn(
                mode,
                Icon::Download,
                "Save image to file…",
                IconTone::Ghost,
                14.0,
                Message::SaveImageRequested(item.id),
            ));
        } else {
            header = header.push(icon_btn(
                mode,
                Icon::Type,
                "Copy as Plain Text (Shift+Enter)",
                IconTone::Ghost,
                14.0,
                Message::CopyItemPlainText(item.id),
            ));
        }

        header = header.push(icon_btn(
            mode,
            Icon::X,
            "Close preview (Esc)",
            IconTone::Ghost,
            14.0,
            Message::ClosePreview,
        ));

        let body: Element<'_, Message> = if let Some(handle) = &preview.image_handle {
            container(
                iced_image(handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(iced::ContentFit::Contain),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
        } else {
            let full = item
                .primary_text()
                .or_else(|| item.as_content().primary_html())
                .unwrap_or_else(|| item.preview_text.clone());
            scrollable(
                container(text(full).size(13).color(p.text_primary))
                    .width(Length::Fill)
                    .padding([6, 8]),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        };

        let panel = column![header, body].spacing(10).height(Length::Fill);

        container(panel)
            .padding([12, 14])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_transform_bar(&self, p: &style::Palette, item_id: i64) -> Element<'_, Message> {
        let mode = self.config.theme;
        let mut bar = Row::new()
            .spacing(6)
            .align_y(Alignment::Center)
            .push(glyph(Icon::Wand, 14.0, p.accent))
            .push(text("Transform & Copy:").size(11.5).color(p.text_secondary));

        for transform in [
            TextTransform::Trim,
            TextTransform::Uppercase,
            TextTransform::Lowercase,
            TextTransform::SingleLine,
            TextTransform::PrettyJson,
            TextTransform::StripUrlTracking,
        ] {
            bar = bar.push(
                button(text(transform.label()).size(11.5))
                    .padding([4, 9])
                    .style(style::setting_toggle_chip(mode, false))
                    .on_press(Message::ApplyTransform(item_id, transform)),
            );
        }

        bar = bar.push(horizontal_space()).push(icon_btn(
            mode,
            Icon::X,
            "Close transform bar (Esc)",
            IconTone::Ghost,
            13.0,
            Message::CloseTransformBar,
        ));

        container(bar)
            .padding([8, 12])
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_item_list<'a>(
        &'a self,
        p: &style::Palette,
        filtered: &[&'a ClipboardItem],
    ) -> Element<'a, Message> {
        let mode = self.config.theme;

        if filtered.is_empty() {
            let empty_msg = if self.filter.is_empty() {
                "Clipboard is empty — copy text or an image anywhere to capture it."
            } else {
                "No items match your current filter."
            };
            return container(text(empty_msg).size(13).color(p.text_muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into();
        }

        let mut list = Column::new().spacing(7).width(Length::Fill);
        let now = Utc::now();
        let visible_count = filtered.len().min(self.visible_limit);

        for (idx, item) in filtered[..visible_count].iter().enumerate() {
            let selected = idx == self.selected_index;
            let is_masked = item.is_sensitive
                && self.config.mask_sensitive_items
                && !self.revealed_items.contains(&item.id);

            let (kind_icon, badge_color) = match item.kind {
                ContentKind::Text => (Icon::FileText, p.accent),
                ContentKind::Image => (Icon::Image, p.info),
                ContentKind::Html => (Icon::Code, p.purple),
                ContentKind::Other => (Icon::Layers, p.text_muted),
            };

            let mut meta_row = row![
                text(format!("{}", idx + 1)).size(11).color(p.text_muted),
                glyph(kind_icon, 13.0, badge_color),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            if item.is_pinned {
                meta_row = meta_row.push(glyph(Icon::Pin, 12.0, p.info));
                if self.config.expand_snippets && has_snippet_placeholders(&item.preview_text) {
                    meta_row = meta_row.push(
                        container(text("SNIPPET").size(9.5))
                            .padding([1, 6])
                            .style(style::pill_badge(p.accent)),
                    );
                }
            }
            if item.is_encrypted {
                meta_row = meta_row.push(glyph(Icon::Lock, 12.0, p.accent));
            }
            if item.is_sensitive {
                meta_row = meta_row.push(glyph(Icon::Shield, 12.0, p.warning));
            }
            if let Some(exp) = item.expires_at {
                meta_row = meta_row.push(
                    container(text(format_expiry_countdown(exp, now)).size(10))
                        .padding([2, 6])
                        .style(style::pill_badge(p.danger)),
                );
            }

            meta_row = meta_row
                .push(
                    text(format!(
                        "{} · {}",
                        format_byte_size(item.byte_size),
                        format_relative_time(item.updated_at, now),
                    ))
                    .size(11)
                    .color(p.text_muted),
                )
                .push(horizontal_space());

            if selected {
                if item.is_sensitive && self.config.mask_sensitive_items {
                    meta_row = meta_row.push(icon_btn(
                        mode,
                        if is_masked { Icon::Eye } else { Icon::EyeOff },
                        if is_masked {
                            "Reveal secret"
                        } else {
                            "Hide secret"
                        },
                        IconTone::Ghost,
                        13.0,
                        Message::ToggleRevealItem(item.id),
                    ));
                }

                meta_row = meta_row
                    .push(icon_btn(
                        mode,
                        Icon::Copy,
                        "Copy (Enter)",
                        IconTone::Accent,
                        13.0,
                        Message::CopyItem(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::Maximize,
                        "Full preview (Ctrl+Space)",
                        IconTone::Ghost,
                        13.0,
                        Message::OpenPreview(item.id),
                    ));

                if item.kind == ContentKind::Image {
                    meta_row = meta_row.push(icon_btn(
                        mode,
                        Icon::Download,
                        "Save image as…",
                        IconTone::Ghost,
                        13.0,
                        Message::SaveImageRequested(item.id),
                    ));
                } else {
                    meta_row = meta_row
                        .push(icon_btn(
                            mode,
                            Icon::Type,
                            "Copy as Plain Text (Shift+Enter)",
                            IconTone::Ghost,
                            13.0,
                            Message::CopyItemPlainText(item.id),
                        ))
                        .push(icon_btn(
                            mode,
                            Icon::Wand,
                            "Quick Transform (Trim, JSON, Clean URL…)",
                            if self.transform_item_id == Some(item.id) {
                                IconTone::Active
                            } else {
                                IconTone::Ghost
                            },
                            13.0,
                            Message::ToggleTransformBar(item.id),
                        ));
                }

                meta_row = meta_row
                    .push(icon_btn(
                        mode,
                        if item.is_pinned {
                            Icon::PinOff
                        } else {
                            Icon::Pin
                        },
                        if item.is_pinned { "Unpin" } else { "Pin item" },
                        if item.is_pinned {
                            IconTone::Active
                        } else {
                            IconTone::Ghost
                        },
                        13.0,
                        Message::TogglePinItem(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::Tag,
                        "Add tag",
                        IconTone::Ghost,
                        13.0,
                        Message::StartAddTag(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::StickyNote,
                        "Edit note",
                        IconTone::Ghost,
                        13.0,
                        Message::StartEditNote(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::Pencil,
                        "Edit text (F2)",
                        IconTone::Ghost,
                        13.0,
                        Message::StartEditItem(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::ArrowUp,
                        "Move up (Ctrl+Up)",
                        IconTone::Ghost,
                        13.0,
                        Message::MoveItemUp(item.id),
                    ))
                    .push(icon_btn(
                        mode,
                        Icon::ArrowDown,
                        "Move down (Ctrl+Down)",
                        IconTone::Ghost,
                        13.0,
                        Message::MoveItemDown(item.id),
                    ));

                if let Some(other_tab) = self.tabs.iter().find(|t| t.id != self.active_tab_id) {
                    meta_row = meta_row.push(icon_btn(
                        mode,
                        Icon::FolderInput,
                        format!("Move to '{}'", other_tab.name),
                        IconTone::Ghost,
                        13.0,
                        Message::MoveItemToTab(item.id, other_tab.id),
                    ));
                }

                meta_row = meta_row.push(icon_btn(
                    mode,
                    Icon::Trash,
                    "Delete (Del)",
                    IconTone::Danger,
                    13.0,
                    Message::DeleteItem(item.id),
                ));
            }

            let mut card_content = Column::new().spacing(6).push(meta_row);

            if is_masked {
                card_content = card_content.push(
                    text("••••••••••••••  (sensitive — click eye icon to reveal)")
                        .size(13)
                        .color(p.warning),
                );
            } else if let Some(handle) = self.image_thumbs.get(&item.id) {
                card_content = card_content.push(
                    iced_image(handle.clone())
                        .height(Length::Fixed(108.0))
                        .content_fit(iced::ContentFit::Contain),
                );
            } else if let Some(snippet) = self.main_match_snippets.get(&item.id) {
                card_content = card_content.push(highlighted_text(
                    snippet.clone(),
                    &self.filter.query,
                    13.5,
                    p.text_primary,
                    p.accent,
                ));
            } else {
                card_content = card_content.push(highlighted_text(
                    item.preview_text.clone(),
                    &self.filter.query,
                    13.5,
                    p.text_primary,
                    p.accent,
                ));
            }

            if let Some(note) = &item.note {
                card_content = card_content.push(
                    row![
                        glyph(Icon::StickyNote, 11.0, p.text_muted),
                        text(note).size(11.5).color(p.text_secondary),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                );
            }

            if !item.tags.is_empty() {
                let mut tags_row = Row::new().spacing(5).align_y(Alignment::Center);
                for tag in &item.tags {
                    if selected {
                        tags_row = tags_row.push(
                            button(
                                row![
                                    text(format!("#{tag}")).size(11),
                                    glyph(Icon::X, 10.0, p.purple),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .padding([2, 8])
                            .style(style::tag_chip(mode, false))
                            .on_press(Message::RemoveTag(item.id, tag.clone())),
                        );
                    } else {
                        tags_row = tags_row.push(
                            container(text(format!("#{tag}")).size(10.5))
                                .padding([2, 8])
                                .style(style::pill_badge(p.purple)),
                        );
                    }
                }
                card_content = card_content.push(tags_row);
            }

            let card = button(card_content)
                .padding([10, 14])
                .width(Length::Fill)
                .style(style::card_button(mode, selected))
                .on_press(if selected {
                    Message::CopyItem(item.id)
                } else {
                    Message::SelectItem(idx)
                });

            list = list.push(card);
        }

        if filtered.len() > visible_count {
            let remaining = filtered.len() - visible_count;
            list = list.push(
                container(
                    button(
                        text(format!("Show more ({remaining} remaining)"))
                            .size(12)
                            .color(p.text_secondary),
                    )
                    .padding([6, 14])
                    .style(style::tab_pill(mode, false))
                    .on_press(Message::LoadMoreItems),
                )
                .width(Length::Fill)
                .center_x(Length::Fill)
                .padding([4, 0]),
            );
        }

        scrollable(list)
            .height(Length::Fill)
            .width(Length::Fill)
            .into()
    }

    fn view_footer(mode: ThemeMode, p: &style::Palette) -> Element<'static, Message> {
        let hint = |key: &'static str, label: &'static str| -> Element<'static, Message> {
            row![
                container(text(key).size(10.5))
                    .padding([2, 6])
                    .style(style::keycap_badge(mode)),
                text(label).size(11).color(p.text_muted),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        };

        let strip = row![
            hint("Enter", "Copy"),
            hint("Shift+Enter", "Plain"),
            hint("Ctrl+Space", "Preview"),
            hint("Ctrl+1-9", "Quick"),
            hint("F2", "Edit"),
            hint("Esc", "Hide"),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        container(strip)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .padding([2, 0])
            .into()
    }

    fn view_quick_search(&self, p: &style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let default_tab_name = self
            .tabs
            .iter()
            .find(|t| t.is_default)
            .map_or(secopy_core::DEFAULT_TAB_NAME, |t| t.name.as_str());

        let mut search_row = row![
            button(
                iced_image(self.app_logo.clone())
                    .width(Length::Fixed(22.0))
                    .height(Length::Fixed(22.0)),
            )
            .padding(3)
            .style(style::icon_button(mode, IconTone::Ghost))
            .on_press(Message::QuickSearchOpenDashboard),
            glyph(Icon::Search, 15.0, p.accent),
            text_input("Search clipboard history…", &self.quick_search_query)
                .id(self.quick_search_input_id.clone())
                .on_input(Message::QuickSearchQueryChanged)
                .padding([6, 4])
                .size(14)
                .style(style::borderless_input(mode))
                .width(Length::Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if !self.quick_search_query.is_empty() {
            search_row = search_row.push(
                button(glyph(Icon::X, 12.0, p.text_muted))
                    .padding(4)
                    .style(style::icon_button(mode, IconTone::Ghost))
                    .on_press(Message::QuickSearchClearQuery),
            );
        }

        let count_text = format!("{}", self.quick_search_results.len());
        search_row = search_row
            .push(
                container(text(count_text).size(10.5))
                    .padding([2, 7])
                    .style(style::keycap_badge(mode)),
            )
            .push(icon_btn(
                mode,
                Icon::Flame,
                "Clear unpinned items",
                IconTone::Danger,
                15.0,
                Message::QuickSearchClearHistory,
            ));

        let search_header = container(search_row).padding([8, 12]).width(Length::Fill);

        let divider = || -> Element<'_, Message> {
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fixed(1.0))
                .style(style::section_divider(mode))
                .into()
        };

        let list_section: Element<'_, Message> = if self.quick_search_results.is_empty() {
            let msg = if self.quick_search_query.trim().is_empty() {
                "Clipboard is empty — copy anything to capture it."
            } else {
                "No matching items found."
            };
            container(text(msg).size(12.5).color(p.text_muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
        } else {
            let now = Utc::now();
            let mut list = Column::new().spacing(3).padding([6, 8]).width(Length::Fill);

            for (idx, entry) in self.quick_search_results.iter().enumerate() {
                let item = &entry.item;
                let selected = idx == self.quick_search_selected;
                let is_masked = item.is_sensitive && self.config.mask_sensitive_items;

                let (kind_icon, icon_color) = match item.kind {
                    ContentKind::Text => (Icon::FileText, p.accent),
                    ContentKind::Image => (Icon::Image, p.info),
                    ContentKind::Html => (Icon::Code, p.purple),
                    ContentKind::Other => (Icon::Layers, p.text_muted),
                };

                let mut row_content = Row::new().spacing(8).align_y(Alignment::Center);

                if idx < 9 {
                    row_content = row_content.push(
                        container(text(format!("{}", idx + 1)).size(10))
                            .padding([1, 5])
                            .style(style::keycap_badge(mode)),
                    );
                }

                row_content = row_content.push(glyph(kind_icon, 13.5, icon_color));

                if item.is_pinned {
                    row_content = row_content.push(glyph(Icon::Pin, 11.5, p.info));
                }

                let main_body: Element<'_, Message> = if is_masked {
                    text("••••••••••••••  (sensitive)")
                        .size(12.5)
                        .color(p.warning)
                        .width(Length::Fill)
                        .into()
                } else if let Some(handle) = self.quick_search_thumbs.get(&item.id) {
                    row![
                        iced_image(handle.clone())
                            .height(Length::Fixed(36.0))
                            .content_fit(iced::ContentFit::Contain),
                        text(format!("Image · {}", format_byte_size(item.byte_size)))
                            .size(11.5)
                            .color(p.text_secondary),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .width(Length::Fill)
                    .into()
                } else {
                    let raw = entry.match_snippet.as_deref().unwrap_or(&item.preview_text);
                    container(highlighted_text(
                        compact_popup_preview(raw, 88),
                        &self.quick_search_query,
                        12.5,
                        p.text_primary,
                        p.accent,
                    ))
                    .width(Length::Fill)
                    .into()
                };

                row_content = row_content.push(main_body);

                if entry.tab_name != default_tab_name {
                    row_content = row_content.push(
                        container(text(&entry.tab_name).size(10))
                            .padding([1, 6])
                            .style(style::popup_tab_pill(mode)),
                    );
                }

                row_content = row_content.push(
                    text(format_relative_time(item.updated_at, now))
                        .size(10.5)
                        .color(p.text_muted),
                );

                if selected {
                    row_content = row_content.push(
                        container(glyph(Icon::CornerDownLeft, 11.5, p.accent))
                            .padding([3, 6])
                            .style(style::pill_badge(p.accent)),
                    );
                }

                let card = button(row_content)
                    .padding([7, 10])
                    .width(Length::Fill)
                    .style(style::popup_row_button(mode, selected))
                    .on_press(Message::QuickSearchCopyItem(item.id));

                list = list.push(card);
            }

            scrollable(list)
                .id(self.quick_search_scroll_id.clone())
                .height(Length::Fill)
                .width(Length::Fill)
                .into()
        };

        let footer_hint = |key: &'static str, label: &'static str| -> Element<'static, Message> {
            row![
                container(text(key).size(9.5))
                    .padding([1, 5])
                    .style(style::keycap_badge(mode)),
                text(label).size(10).color(p.text_muted),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        };

        let footer = container(
            row![
                footer_hint("Enter", "Copy"),
                footer_hint("Shift+Enter", "Plain"),
                footer_hint("Up/Down", "Select"),
                footer_hint("Esc", "Close"),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .width(Length::Fill)
        .center_x(Length::Fill);

        let body = column![search_header, divider(), list_section, footer]
            .width(Length::Fill)
            .height(Length::Fill);

        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::popup_shell(mode))
            .into()
    }

    fn handle_background_event(&mut self, event: AppEvent) -> Task<Message> {
        match event {
            AppEvent::ClipboardChanged(content) => {
                if !self.config.monitoring_enabled {
                    return Task::none();
                }
                if !self.config.ignored_apps.is_empty() {
                    if let Some(app_id) = secopy_platform::active_window_app_id() {
                        if self.config.is_app_ignored(&app_id) {
                            info!(%app_id, "skipping clipboard capture from ignored application");
                            return Task::none();
                        }
                    }
                }
                let Some(mut sanitized) = self.guard.sanitize(content) else {
                    return Task::none();
                };

                let detected = self.config.auto_detect_sensitive
                    && self.detector.inspect_content(&sanitized).is_some();
                let mimes: Vec<String> = sanitized.formats.keys().cloned().collect();
                let hook_text = sanitized.primary_text().unwrap_or_default();
                let outcome = self
                    .script_engine
                    .run_on_copy_hooks(&hook_text, &mimes, detected);

                if outcome.ignore {
                    return Task::none();
                }
                if let Some(replaced) = outcome.replaced_text {
                    sanitized = ClipboardContent::from_text(replaced);
                }

                let target_tab_id = if let Some(tab_name) = outcome.target_tab.as_deref() {
                    self.resolve_or_create_tab(tab_name)
                } else {
                    self.storage
                        .default_tab()
                        .map_or(self.active_tab_id, |t| t.id)
                };

                let (is_sensitive, expires_at) = self.classify_sensitivity(
                    &sanitized,
                    outcome.force_sensitive,
                    outcome.ttl_seconds,
                );

                match self.storage.insert_or_bump_with_options(
                    target_tab_id,
                    &sanitized,
                    is_sensitive,
                    expires_at,
                ) {
                    Ok(item) => {
                        if outcome.pin {
                            let _ = self.storage.set_pinned(item.id, true);
                        }
                        if let Some(note) = outcome.note.as_deref() {
                            let _ = self.storage.set_note(item.id, Some(note));
                        }
                        for tag in &outcome.tags {
                            let _ = self.storage.add_tag(item.id, tag);
                        }
                        self.tabs = self.storage.list_tabs().unwrap_or_default();
                        if item.tab_id == self.active_tab_id && self.main_window.is_some() {
                            self.reload_active_tab();
                        }
                        if self.quick_search_window.is_some() {
                            self.refresh_quick_search_results();
                        }
                        self.sync_tray();
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to store clipboard item");
                    }
                }
                Task::none()
            }
            AppEvent::Tray(tray_event) => match tray_event {
                TrayEvent::ToggleQuickSearch => self.toggle_quick_search_window(),
                TrayEvent::ToggleWindow => self.toggle_main_window(),
                TrayEvent::OpenPreferences => {
                    self.show_settings = true;
                    self.show_vault_panel = false;
                    self.shortcut_status = self.shortcut.status();
                    self.open_main_window()
                }
                TrayEvent::ToggleVault => {
                    if self.storage.is_vault_unlocked() {
                        self.lock_vault_state("Vault locked from system tray.");
                        Task::none()
                    } else {
                        self.show_vault_panel = true;
                        self.show_settings = false;
                        self.open_main_window()
                    }
                }
                TrayEvent::ToggleMonitoring => self.update(Message::ToggleMonitoring),
                TrayEvent::SelectRecentItem(id) => self.copy_item_with_options(id, false, false),
                TrayEvent::Quit => iced::exit(),
            },
            AppEvent::Shortcut(ShortcutEvent::ToggleQuickSearch) => {
                self.toggle_quick_search_window()
            }
            AppEvent::Shortcut(ShortcutEvent::ToggleWindow) => self.toggle_main_window(),
            AppEvent::Ipc(shared_req) => {
                if let Some(req) = shared_req.take() {
                    return self.handle_ipc_request(req);
                }
                Task::none()
            }
            AppEvent::HousekeepingTick {
                purged_expired,
                run_sync,
            } => {
                if purged_expired > 0 {
                    info!(
                        purged = purged_expired,
                        "purged expired sensitive clipboard items"
                    );
                    if self.main_window.is_some() {
                        self.reload_active_tab();
                    }
                    if self.quick_search_window.is_some() {
                        self.refresh_quick_search_results();
                    }
                    self.sync_tray();
                }
                if run_sync {
                    self.run_background_folder_syncs();
                }
                if self.vault_unlocked && self.config.vault_auto_lock_minutes > 0 {
                    let timeout = StdDuration::from_secs(self.config.vault_auto_lock_minutes * 60);
                    if self.last_activity.elapsed() >= timeout {
                        self.lock_vault_state("Vault auto-locked due to inactivity.");
                    }
                }
                Task::none()
            }
        }
    }

    fn handle_ipc_request(&mut self, req: IpcRequest) -> Task<Message> {
        match req.command {
            IpcCommand::Ping => {
                let _ = req.reply.send(IpcResponse::ok("pong"));
                Task::none()
            }
            IpcCommand::Toggle => {
                let _ = req.reply.send(IpcResponse::ok("toggled"));
                self.toggle_main_window()
            }
            IpcCommand::QuickSearch => {
                let _ = req.reply.send(IpcResponse::ok("quick_search"));
                self.toggle_quick_search_window()
            }
            IpcCommand::Show => {
                let _ = req.reply.send(IpcResponse::ok("shown"));
                self.open_main_window()
            }
            IpcCommand::Hide => {
                let _ = req.reply.send(IpcResponse::ok("hidden"));
                self.hide_main_window()
            }
            IpcCommand::Pause => {
                self.config.monitoring_enabled = false;
                self.save_config();
                self.sync_tray();
                let _ = req.reply.send(IpcResponse::ok("paused"));
                Task::none()
            }
            IpcCommand::Resume => {
                self.config.monitoring_enabled = true;
                self.save_config();
                self.sync_tray();
                let _ = req.reply.send(IpcResponse::ok("resumed"));
                Task::none()
            }
            IpcCommand::LockVault => {
                self.lock_vault_state("Vault locked via CLI.");
                let _ = req.reply.send(IpcResponse::ok("locked"));
                Task::none()
            }
            IpcCommand::Quit => {
                let _ = req.reply.send(IpcResponse::ok("quitting"));
                iced::exit()
            }
            IpcCommand::Read { index, tab } => {
                let response = self.exec_ipc_read(index, tab.as_deref());
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Add {
                text,
                tab,
                sensitive,
            } => {
                let response = self.exec_ipc_add(text, tab.as_deref(), sensitive);
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Copy { index, text, tab } => {
                let response = self.exec_ipc_copy(index, text, tab.as_deref());
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::List { tab, limit } => {
                let response = self.exec_ipc_list(tab.as_deref(), limit);
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Tab { name, encrypted } => {
                let response = self.exec_ipc_tab(name.as_deref(), encrypted);
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Pin { index, tab, pinned } => {
                let response = self.exec_ipc_pin(index, tab.as_deref(), pinned);
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Tag {
                index,
                tab,
                tag,
                remove,
            } => {
                let response = self.exec_ipc_tag(index, tab.as_deref(), &tag, remove);
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Note { index, tab, note } => {
                let response = self.exec_ipc_note(index, tab.as_deref(), note.as_deref());
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Sync { tab, dir } => {
                let response = self.exec_ipc_sync(tab.as_deref(), dir.as_deref());
                let _ = req.reply.send(response);
                Task::none()
            }
            IpcCommand::Eval { script } => {
                let response = self.exec_ipc_eval(&script);
                let _ = req.reply.send(response);
                Task::none()
            }
        }
    }

    fn exec_ipc_read(&self, index: usize, tab_name: Option<&str>) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        match self.storage.get_item_by_index(tab.id, index) {
            Ok(Some(item)) => {
                if item.is_encrypted && item.formats.is_empty() {
                    IpcResponse::err(format!("tab '{}' is encrypted and locked", tab.name))
                } else {
                    let body = item.primary_text().unwrap_or(item.preview_text);
                    IpcResponse::ok_data(body)
                }
            }
            Ok(None) => IpcResponse::err(format!("no item at index {index}")),
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_add(
        &mut self,
        text: String,
        tab_name: Option<&str>,
        sensitive: bool,
    ) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        let content = ClipboardContent::from_text(text);
        let (is_sensitive, expires_at) = self.classify_sensitivity(&content, sensitive, None);
        match self
            .storage
            .insert_or_bump_with_options(tab.id, &content, is_sensitive, expires_at)
        {
            Ok(_) => {
                if tab.id == self.active_tab_id {
                    self.reload_active_tab();
                }
                self.sync_tray();
                IpcResponse::ok("added")
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_copy(
        &mut self,
        index: Option<usize>,
        text: Option<String>,
        tab_name: Option<&str>,
    ) -> IpcResponse {
        if let Some(literal) = text {
            return match self
                .clipboard
                .set_content(&ClipboardContent::from_text(literal))
            {
                Ok(()) => IpcResponse::ok("copied"),
                Err(err) => IpcResponse::err(err.to_string()),
            };
        }

        let idx = index.unwrap_or(0);
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        match self.storage.get_item_by_index(tab.id, idx) {
            Ok(Some(item)) => {
                if item.is_encrypted && item.formats.is_empty() {
                    return IpcResponse::err("vault is locked");
                }
                match self.clipboard.set_content(&item.as_content()) {
                    Ok(()) => {
                        let _ = self.storage.bump_item(item.id);
                        if self.main_window.is_some() && item.tab_id == self.active_tab_id {
                            self.reload_active_tab();
                        }
                        if self.quick_search_window.is_some() {
                            self.refresh_quick_search_results();
                        }
                        self.sync_tray();
                        IpcResponse::ok("copied")
                    }
                    Err(err) => IpcResponse::err(err.to_string()),
                }
            }
            Ok(None) => IpcResponse::err(format!("no item at index {idx}")),
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_list(&self, tab_name: Option<&str>, limit: usize) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        match self.storage.list_item_summaries(tab.id, limit) {
            Ok(items) => {
                let mut lines = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let preview = if item.is_sensitive && self.config.mask_sensitive_items {
                        "•••••••• (sensitive)".to_string()
                    } else {
                        item.preview_text.replace('\n', " ")
                    };
                    let pin_prefix = if item.is_pinned { "[PIN] " } else { "" };
                    let tags_suffix = if item.tags.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " ({})",
                            item.tags
                                .iter()
                                .map(|t| format!("#{t}"))
                                .collect::<Vec<_>>()
                                .join(" ")
                        )
                    };
                    lines.push(format!(
                        "{i}: {pin_prefix}[{}] {preview}{tags_suffix}",
                        item.kind.badge_label()
                    ));
                }
                IpcResponse::ok_data(lines.join("\n"))
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_tab(&mut self, name: Option<&str>, encrypted: bool) -> IpcResponse {
        if let Some(tab_name) = name {
            match self.storage.find_tab_by_name(tab_name) {
                Ok(Some(existing)) => {
                    self.active_tab_id = existing.id;
                    self.sync_dir_input = existing.sync_dir.unwrap_or_default();
                    self.reload_active_tab();
                    IpcResponse::ok_data(existing.name)
                }
                Ok(None) => match self.storage.create_tab_with_options(
                    tab_name,
                    self.config.max_items_per_tab,
                    encrypted,
                ) {
                    Ok(created) => {
                        self.tabs = self.storage.list_tabs().unwrap_or_default();
                        self.active_tab_id = created.id;
                        self.sync_dir_input.clear();
                        self.reload_active_tab();
                        IpcResponse::ok_data(created.name)
                    }
                    Err(err) => IpcResponse::err(err.to_string()),
                },
                Err(err) => IpcResponse::err(err.to_string()),
            }
        } else {
            let lines: Vec<String> = self
                .tabs
                .iter()
                .map(|t| {
                    let mut flags = Vec::new();
                    if t.is_encrypted {
                        flags.push("encrypted".to_string());
                    }
                    if let Some(dir) = &t.sync_dir {
                        flags.push(format!("sync:{dir}"));
                    }
                    if flags.is_empty() {
                        t.name.clone()
                    } else {
                        format!("{} [{}]", t.name, flags.join(", "))
                    }
                })
                .collect();
            IpcResponse::ok_data(lines.join("\n"))
        }
    }

    fn exec_ipc_pin(&mut self, index: usize, tab_name: Option<&str>, pinned: bool) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        let Ok(Some(item)) = self.storage.get_item_by_index(tab.id, index) else {
            return IpcResponse::err(format!("no item at index {index}"));
        };
        match self.storage.set_pinned(item.id, pinned) {
            Ok(()) => {
                if tab.id == self.active_tab_id {
                    self.reload_active_tab();
                }
                IpcResponse::ok(if pinned { "pinned" } else { "unpinned" })
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_tag(
        &mut self,
        index: usize,
        tab_name: Option<&str>,
        tag: &str,
        remove: bool,
    ) -> IpcResponse {
        let target_tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        let Ok(Some(item)) = self.storage.get_item_by_index(target_tab.id, index) else {
            return IpcResponse::err(format!("no item at index {index}"));
        };
        let res = if remove {
            self.storage.remove_tag(item.id, tag)
        } else {
            self.storage.add_tag(item.id, tag)
        };
        match res {
            Ok(()) => {
                if target_tab.id == self.active_tab_id {
                    self.reload_active_tab();
                }
                IpcResponse::ok("updated")
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_note(
        &mut self,
        index: usize,
        tab_name: Option<&str>,
        note: Option<&str>,
    ) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        let Ok(Some(item)) = self.storage.get_item_by_index(tab.id, index) else {
            return IpcResponse::err(format!("no item at index {index}"));
        };
        match self.storage.set_note(item.id, note) {
            Ok(()) => {
                if tab.id == self.active_tab_id {
                    self.reload_active_tab();
                }
                IpcResponse::ok("updated")
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_sync(&mut self, tab_name: Option<&str>, dir: Option<&str>) -> IpcResponse {
        let tab = match self.resolve_tab_by_name(tab_name) {
            Ok(t) => t,
            Err(err) => return IpcResponse::err(err),
        };
        if let Some(path) = dir {
            if let Err(err) = self.storage.set_tab_sync_dir(tab.id, Some(path)) {
                return IpcResponse::err(err.to_string());
            }
            self.tabs = self.storage.list_tabs().unwrap_or_default();
        }
        match sync_tab_with_folder(&self.storage, tab.id, &self.guard) {
            Ok(summary) => {
                if tab.id == self.active_tab_id {
                    self.reload_active_tab();
                }
                IpcResponse::ok_data(format!(
                    "synced '{}': {} exported, {} imported",
                    tab.name, summary.exported, summary.imported
                ))
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn exec_ipc_eval(&mut self, script: &str) -> IpcResponse {
        let default_tab_id = self
            .storage
            .default_tab()
            .map_or(self.active_tab_id, |t| t.id);
        match ScriptEngine::eval_expression(
            script,
            &self.storage,
            default_tab_id,
            self.config.max_items_per_tab,
        ) {
            Ok(out) => {
                self.tabs = self.storage.list_tabs().unwrap_or_default();
                self.reload_active_tab();
                self.sync_tray();
                IpcResponse::ok_data(out)
            }
            Err(err) => IpcResponse::err(err.to_string()),
        }
    }

    fn resolve_tab_by_name(&self, name: Option<&str>) -> std::result::Result<Tab, String> {
        if let Some(tab_name) = name {
            self.storage
                .find_tab_by_name(tab_name)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("tab not found: {tab_name}"))
        } else {
            self.storage.default_tab().map_err(|e| e.to_string())
        }
    }

    fn resolve_or_create_tab(&self, name: &str) -> i64 {
        if let Ok(Some(tab)) = self.storage.find_tab_by_name(name) {
            return tab.id;
        }
        if let Ok(created) = self.storage.create_tab(name, self.config.max_items_per_tab) {
            return created.id;
        }
        self.storage
            .default_tab()
            .map_or(self.active_tab_id, |t| t.id)
    }

    fn run_active_tab_sync(&mut self) {
        match sync_tab_with_folder(&self.storage, self.active_tab_id, &self.guard) {
            Ok(summary) => {
                self.status_banner = Some(format!(
                    "Folder sync complete: {} exported, {} imported.",
                    summary.exported, summary.imported
                ));
                self.reload_active_tab();
                self.sync_tray();
            }
            Err(err) => {
                self.status_banner = Some(format!("Folder sync failed: {err}"));
            }
        }
    }

    fn run_background_folder_syncs(&mut self) {
        let mut active_changed = false;
        for tab in &self.tabs {
            if !tab.is_encrypted && tab.sync_dir.is_some() {
                if let Ok(summary) = sync_tab_with_folder(&self.storage, tab.id, &self.guard) {
                    if summary.imported > 0 && tab.id == self.active_tab_id {
                        active_changed = true;
                    }
                }
            }
        }
        if active_changed {
            self.reload_active_tab();
            self.sync_tray();
        }
    }

    fn handle_vault_submit(&mut self) {
        let pass = self.vault_passphrase.clone();
        let confirm = self.vault_confirm.clone();
        self.vault_passphrase.clear();
        self.vault_confirm.clear();

        if pass.is_empty() {
            self.status_banner = Some("Passphrase cannot be empty.".to_string());
            return;
        }

        let has_vault = self.storage.has_vault().unwrap_or(false);
        let is_unlocked = self.storage.is_vault_unlocked();

        let result = if is_unlocked {
            if pass != confirm {
                self.status_banner = Some("Passphrase confirmation does not match.".to_string());
                return;
            }
            self.storage
                .change_vault_passphrase(&pass)
                .map(|()| "Vault passphrase updated.")
        } else if has_vault {
            self.storage.unlock_vault(&pass).map(|()| "Vault unlocked.")
        } else {
            if pass != confirm {
                self.status_banner = Some("Passphrase confirmation does not match.".to_string());
                return;
            }
            self.storage
                .initialize_vault(&pass)
                .map(|()| "Vault created and unlocked.")
        };

        match result {
            Ok(msg) => {
                if self.save_to_keyring {
                    if let Err(err) = self.keyring.store_passphrase(&pass) {
                        warn!(error = %err, "failed to store passphrase in OS keyring");
                    }
                }
                self.has_vault = self.storage.has_vault().unwrap_or(true);
                self.vault_unlocked = self.storage.is_vault_unlocked();
                self.show_vault_panel = false;
                self.status_banner = Some(msg.to_string());
                self.reload_active_tab();
                if self.quick_search_window.is_some() {
                    self.refresh_quick_search_results();
                }
                self.sync_tray();
            }
            Err(err) => {
                self.status_banner = Some(format!("Vault error: {err}"));
            }
        }
    }

    fn lock_vault_state(&mut self, banner: &str) {
        self.storage.lock_vault();
        self.vault_unlocked = false;
        self.revealed_items.clear();
        self.image_thumbs.clear();
        self.quick_search_results.clear();
        self.quick_search_thumbs.clear();
        self.editor = EditorState::Closed;
        self.meta_editor = MetaEditorState::Closed;
        self.preview = None;
        self.transform_item_id = None;
        self.status_banner = Some(banner.to_string());
        self.reload_active_tab();
        if self.quick_search_window.is_some() {
            self.refresh_quick_search_results();
        }
        self.sync_tray();
    }

    fn classify_sensitivity(
        &self,
        content: &ClipboardContent,
        force_sensitive: bool,
        ttl_override: Option<u64>,
    ) -> (bool, Option<DateTime<Utc>>) {
        let detected =
            self.config.auto_detect_sensitive && self.detector.inspect_content(content).is_some();
        let is_sensitive = force_sensitive || detected;
        let ttl = ttl_override.unwrap_or(self.config.sensitive_ttl_seconds);
        let expires_at = if (is_sensitive || ttl_override.is_some()) && ttl > 0 {
            Some(Utc::now() + Duration::seconds(ttl as i64))
        } else {
            None
        };
        (is_sensitive, expires_at)
    }

    fn is_active_tab_locked(&self) -> bool {
        let is_tab_encrypted = self
            .tabs
            .iter()
            .find(|t| t.id == self.active_tab_id)
            .is_some_and(|t| t.is_encrypted);
        is_tab_encrypted && !self.vault_unlocked
    }

    fn handle_key_press(
        &mut self,
        window_id: window::Id,
        key: &Key,
        modifiers: Modifiers,
    ) -> Task<Message> {
        if self.quick_search_window == Some(window_id) {
            return self.handle_quick_search_key_press(key, modifiers);
        }

        if !matches!(self.editor, EditorState::Closed) {
            if *key == Key::Named(Named::Escape) {
                self.editor = EditorState::Closed;
            }
            return Task::none();
        }
        if !matches!(self.meta_editor, MetaEditorState::Closed) {
            if *key == Key::Named(Named::Escape) {
                self.meta_editor = MetaEditorState::Closed;
            }
            return Task::none();
        }
        if self.show_vault_panel {
            if *key == Key::Named(Named::Escape) {
                self.show_vault_panel = false;
                self.vault_passphrase.clear();
                self.vault_confirm.clear();
            }
            return Task::none();
        }
        if self.show_settings {
            if self.recording_shortcut {
                if *key == Key::Named(Named::Escape) {
                    self.recording_shortcut = false;
                    self.status_banner = None;
                } else {
                    self.capture_recorded_shortcut(key, modifiers);
                }
                return Task::none();
            }
            if *key == Key::Named(Named::Escape) {
                self.show_settings = false;
            }
            return Task::none();
        }
        if let Some(preview_id) = self.preview.as_ref().map(|pr| pr.item.id) {
            match key.as_ref() {
                Key::Named(Named::Escape) => {
                    self.preview = None;
                }
                Key::Named(Named::Enter) => {
                    self.preview = None;
                    return self.copy_item_with_options(preview_id, modifiers.shift(), false);
                }
                _ => {}
            }
            return Task::none();
        }

        match key.as_ref() {
            Key::Named(Named::Escape) => {
                if self.transform_item_id.is_some() {
                    self.transform_item_id = None;
                    Task::none()
                } else if self.filter.query.is_empty() {
                    self.hide_main_window()
                } else {
                    self.filter.query.clear();
                    self.selected_index = 0;
                    self.reload_active_tab();
                    Task::none()
                }
            }
            Key::Named(Named::ArrowDown) => {
                let filtered = self.filtered_items();
                if modifiers.control() {
                    if let Some(item) = filtered.get(self.selected_index) {
                        return self.update(Message::MoveItemDown(item.id));
                    }
                } else if !filtered.is_empty() {
                    self.selected_index = (self.selected_index + 1).min(filtered.len() - 1);
                    if self.selected_index >= self.visible_limit {
                        self.visible_limit = self.visible_limit.saturating_add(VISIBLE_ITEMS_STEP);
                        self.ensure_visible_thumbnails();
                    }
                }
                Task::none()
            }
            Key::Named(Named::ArrowUp) => {
                let filtered = self.filtered_items();
                if modifiers.control() {
                    if let Some(item) = filtered.get(self.selected_index) {
                        return self.update(Message::MoveItemUp(item.id));
                    }
                } else {
                    self.selected_index = self.selected_index.saturating_sub(1);
                }
                Task::none()
            }
            Key::Named(Named::Enter) => {
                if self.creating_tab || self.is_active_tab_locked() {
                    return Task::none();
                }
                if let Some(item) = self.filtered_items().get(self.selected_index) {
                    let id = item.id;
                    return self.copy_item_with_options(id, modifiers.shift(), false);
                }
                Task::none()
            }
            Key::Named(Named::Space) if modifiers.control() => {
                if let Some(item) = self.filtered_items().get(self.selected_index) {
                    let id = item.id;
                    return self.open_item_preview(id);
                }
                Task::none()
            }
            Key::Named(Named::F2) => {
                if let Some(item) = self.filtered_items().get(self.selected_index) {
                    let id = item.id;
                    return self.update(Message::StartEditItem(id));
                }
                Task::none()
            }
            Key::Named(Named::Delete) if self.filter.query.is_empty() && !self.creating_tab => {
                if let Some(item) = self.filtered_items().get(self.selected_index) {
                    let id = item.id;
                    return self.update(Message::DeleteItem(id));
                }
                Task::none()
            }
            Key::Character("f" | "F") if modifiers.control() => {
                text_input::focus(self.search_input_id.clone())
            }
            Key::Character(ch) if modifiers.control() && ch.len() == 1 => {
                if let Some(digit) = ch.chars().next().and_then(|c| c.to_digit(10)) {
                    if (1..=9).contains(&digit) {
                        let idx = (digit - 1) as usize;
                        if let Some(item) = self.filtered_items().get(idx) {
                            let id = item.id;
                            return self.copy_item_with_options(id, modifiers.shift(), false);
                        }
                    }
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn filtered_items(&self) -> Vec<&ClipboardItem> {
        if self.filter.query.trim().is_empty() {
            self.items
                .iter()
                .filter(|item| self.filter.matches(item))
                .collect()
        } else {
            self.items.iter().collect()
        }
    }

    fn reload_active_tab(&mut self) {
        self.main_match_snippets.clear();
        if self.filter.query.trim().is_empty() {
            self.items = self
                .storage
                .list_item_summaries(self.active_tab_id, MAX_DISPLAY_ITEMS)
                .unwrap_or_default();
        } else {
            let results = self
                .storage
                .search_items(Some(self.active_tab_id), &self.filter, MAX_DISPLAY_ITEMS)
                .unwrap_or_default();
            self.items = results
                .into_iter()
                .map(|entry| {
                    if let Some(snippet) = entry.match_snippet {
                        self.main_match_snippets.insert(entry.item.id, snippet);
                    }
                    entry.item
                })
                .collect();
        }
        self.available_tags = self
            .storage
            .list_tags_in_tab(self.active_tab_id)
            .unwrap_or_default();

        // Drop cached thumbnails for items that are no longer in this tab.
        let active_ids: HashSet<i64> = self.items.iter().map(|i| i.id).collect();
        self.image_thumbs.retain(|id, _| active_ids.contains(id));

        self.ensure_visible_thumbnails();

        let max_idx = self.filtered_items().len().saturating_sub(1);
        self.selected_index = self.selected_index.min(max_idx);
    }

    fn handle_quick_search_key_press(&mut self, key: &Key, modifiers: Modifiers) -> Task<Message> {
        match key.as_ref() {
            Key::Named(Named::Escape) => self.close_quick_search_window(),
            Key::Named(Named::ArrowDown) => {
                if !self.quick_search_results.is_empty() {
                    self.quick_search_selected =
                        (self.quick_search_selected + 1).min(self.quick_search_results.len() - 1);
                    return self.snap_quick_search_scroll();
                }
                Task::none()
            }
            Key::Named(Named::ArrowUp) => {
                self.quick_search_selected = self.quick_search_selected.saturating_sub(1);
                self.snap_quick_search_scroll()
            }
            Key::Named(Named::Enter) => {
                if let Some(entry) = self.quick_search_results.get(self.quick_search_selected) {
                    let id = entry.item.id;
                    return self.copy_item_with_options(id, modifiers.shift(), true);
                }
                Task::none()
            }
            Key::Character("o" | "O") if modifiers.control() => {
                self.update(Message::QuickSearchOpenDashboard)
            }
            Key::Character("f" | "F") if modifiers.control() => {
                text_input::focus(self.quick_search_input_id.clone())
            }
            Key::Character(ch) if modifiers.control() && ch.len() == 1 => {
                if let Some(digit) = ch.chars().next().and_then(|c| c.to_digit(10)) {
                    if (1..=9).contains(&digit) {
                        let idx = (digit - 1) as usize;
                        if let Some(entry) = self.quick_search_results.get(idx) {
                            let id = entry.item.id;
                            return self.copy_item_with_options(id, modifiers.shift(), true);
                        }
                    }
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn refresh_quick_search_results(&mut self) {
        let filter = ItemFilter::new(self.quick_search_query.clone());
        self.quick_search_results = self
            .storage
            .search_items(None, &filter, QUICK_SEARCH_LIMIT)
            .unwrap_or_default();

        let active_ids: HashSet<i64> = self
            .quick_search_results
            .iter()
            .map(|r| r.item.id)
            .collect();
        self.quick_search_thumbs
            .retain(|id, _| active_ids.contains(id));
        self.ensure_quick_search_thumbnails();

        let max_idx = self.quick_search_results.len().saturating_sub(1);
        self.quick_search_selected = self.quick_search_selected.min(max_idx);
    }

    fn ensure_quick_search_thumbnails(&mut self) {
        let missing_ids: Vec<i64> = self
            .quick_search_results
            .iter()
            .take(16)
            .filter(|entry| {
                entry.item.kind == ContentKind::Image
                    && !(entry.item.is_sensitive && self.config.mask_sensitive_items)
                    && !self.quick_search_thumbs.contains_key(&entry.item.id)
            })
            .map(|entry| entry.item.id)
            .collect();

        for id in missing_ids {
            if let Ok(Some(full)) = self.storage.get_item(id) {
                if let Some((_, bytes)) = full.primary_image() {
                    if let Some(thumb) = build_thumbnail_handle(bytes) {
                        self.quick_search_thumbs.insert(id, thumb);
                    }
                }
            }
        }
    }

    fn copy_item_from_quick_search(&mut self, item_id: i64) -> Task<Message> {
        self.copy_item_with_options(item_id, false, true)
    }

    #[allow(clippy::cast_precision_loss)]
    fn snap_quick_search_scroll(&self) -> Task<Message> {
        let len = self.quick_search_results.len();
        if len <= 1 {
            return scrollable::snap_to(
                self.quick_search_scroll_id.clone(),
                scrollable::RelativeOffset::START,
            );
        }
        let ratio = (self.quick_search_selected as f32 / (len - 1) as f32).clamp(0.0, 1.0);
        scrollable::snap_to(
            self.quick_search_scroll_id.clone(),
            scrollable::RelativeOffset { x: 0.0, y: ratio },
        )
    }

    fn open_quick_search_window(&mut self) -> Task<Message> {
        if self.config.theme == ThemeMode::System {
            system_theme::refresh();
        }
        if let Some(id) = self.quick_search_window {
            self.refresh_quick_search_results();
            return Task::batch([
                window::gain_focus(id),
                text_input::focus(self.quick_search_input_id.clone()),
            ]);
        }

        self.quick_search_query.clear();
        self.quick_search_selected = 0;
        self.quick_search_had_focus = false;
        self.quick_search_opened_at = Some(Instant::now());
        self.refresh_quick_search_results();

        #[cfg(target_os = "linux")]
        let platform_specific = window::settings::PlatformSpecific {
            application_id: secopy_core::APP_ID.to_string(),
            ..Default::default()
        };
        #[cfg(not(target_os = "linux"))]
        let platform_specific = window::settings::PlatformSpecific::default();

        let settings = window::Settings {
            size: Size::new(QUICK_SEARCH_WIDTH, QUICK_SEARCH_HEIGHT),
            position: window::Position::Centered,
            resizable: false,
            decorations: false,
            level: window::Level::AlwaysOnTop,
            icon: load_window_icon(),
            exit_on_close_request: false,
            platform_specific,
            ..Default::default()
        };

        let (id, open_task) = window::open(settings);
        self.quick_search_window = Some(id);
        open_task.map(Message::QuickSearchOpened)
    }

    fn close_quick_search_window(&mut self) -> Task<Message> {
        self.quick_search_results.clear();
        self.quick_search_results.shrink_to_fit();
        self.quick_search_thumbs.clear();
        self.quick_search_thumbs.shrink_to_fit();
        self.quick_search_query.clear();
        self.quick_search_had_focus = false;
        self.quick_search_opened_at = None;
        if let Some(id) = self.quick_search_window.take() {
            if self.focused_window == Some(id) {
                self.focused_window = None;
            }
            window::close(id)
        } else {
            Task::none()
        }
    }

    fn toggle_quick_search_window(&mut self) -> Task<Message> {
        if self.quick_search_window.is_some() {
            self.close_quick_search_window()
        } else {
            self.open_quick_search_window()
        }
    }

    fn apply_shortcut_input(&mut self) {
        let spec = match HotkeySpec::parse(&self.shortcut_input) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.status_banner = Some(format!("Invalid hotkey: {err}"));
                return;
            }
        };

        let canonical = spec.to_display_string();
        self.shortcut_input.clone_from(&canonical);
        self.config.toggle_shortcut.clone_from(&canonical);
        self.save_config();

        match self.shortcut.update_shortcut(&spec) {
            Ok(next_status) => {
                self.shortcut_status = next_status;
                self.status_banner = Some(format!("Quick-Search hotkey updated to {canonical}."));
            }
            Err(err) => {
                self.shortcut_status = self.shortcut.status();
                self.status_banner = Some(format!(
                    "Saved {canonical} in config, but OS registration failed: {err}"
                ));
            }
        }
    }

    fn ensure_visible_thumbnails(&mut self) {
        let missing_ids: Vec<i64> = self
            .items
            .iter()
            .take(self.visible_limit)
            .filter(|item| {
                item.kind == ContentKind::Image && !self.image_thumbs.contains_key(&item.id)
            })
            .map(|item| item.id)
            .collect();

        for id in missing_ids {
            if let Ok(Some(full)) = self.storage.get_item(id) {
                if let Some((_, bytes)) = full.primary_image() {
                    if let Some(thumb) = build_thumbnail_handle(bytes) {
                        self.image_thumbs.insert(id, thumb);
                    }
                }
            }
        }
    }

    fn release_ui_cache(&mut self) {
        self.items.clear();
        self.items.shrink_to_fit();
        self.main_match_snippets.clear();
        self.image_thumbs.clear();
        self.image_thumbs.shrink_to_fit();
        self.revealed_items.clear();
        self.preview = None;
        self.transform_item_id = None;
        self.visible_limit = INITIAL_VISIBLE_ITEMS;
    }

    fn copy_item_with_options(
        &mut self,
        item_id: i64,
        plain_text_only: bool,
        from_quick_search: bool,
    ) -> Task<Message> {
        let item = match self.storage.get_item(item_id) {
            Ok(Some(item)) => item,
            Ok(None) => {
                return if from_quick_search {
                    self.close_quick_search_window()
                } else {
                    Task::none()
                };
            }
            Err(err) => {
                self.status_banner = Some(format!("Read error: {err}"));
                return if from_quick_search {
                    self.close_quick_search_window()
                } else {
                    Task::none()
                };
            }
        };

        if item.is_encrypted && item.formats.is_empty() {
            if from_quick_search {
                return self.close_quick_search_window();
            }
            self.show_vault_panel = true;
            self.status_banner =
                Some("Unlock the vault before copying encrypted items.".to_string());
            return text_input::focus(self.vault_input_id.clone());
        }

        let mut payload = if plain_text_only {
            if let Some(plain) = item.primary_text() {
                ClipboardContent::from_text(plain)
            } else {
                item.as_content()
            }
        } else {
            item.as_content()
        };

        if self.config.expand_snippets && item.is_pinned {
            if let Some(txt) = payload.primary_text() {
                let (expanded, changed) = expand_snippet_placeholders(&txt);
                if changed {
                    payload = ClipboardContent::from_text(expanded);
                }
            }
        }

        if let Err(err) = self.clipboard.set_content(&payload) {
            warn!(item_id, error = %err, "failed to write selected item to clipboard");
            self.status_banner = Some(format!("Copy failed: {err}"));
            return if from_quick_search {
                self.close_quick_search_window()
            } else {
                Task::none()
            };
        }

        if let Err(err) = self.storage.bump_item(item_id) {
            warn!(item_id, error = %err, "failed to bump copied item to top");
        }
        if self.main_window.is_some() && item.tab_id == self.active_tab_id {
            self.reload_active_tab();
            self.selected_index = 0;
        }
        self.sync_tray();

        self.status_banner = None;
        self.transform_item_id = None;

        if from_quick_search {
            let task = self.close_quick_search_window();
            if self.config.auto_paste {
                secopy_platform::trigger_paste();
            }
            return task;
        }

        if self.config.auto_paste {
            let task = self.hide_main_window();
            secopy_platform::trigger_paste();
            return task;
        }

        if self.config.hide_on_copy {
            self.hide_main_window()
        } else {
            Task::none()
        }
    }

    fn open_item_preview(&mut self, item_id: i64) -> Task<Message> {
        match self.storage.get_item(item_id) {
            Ok(Some(item)) => {
                if item.is_encrypted && item.formats.is_empty() {
                    self.show_vault_panel = true;
                    self.status_banner =
                        Some("Unlock the vault before previewing encrypted items.".to_string());
                    return text_input::focus(self.vault_input_id.clone());
                }
                let image_handle = item
                    .primary_image()
                    .map(|(_, bytes)| iced_image::Handle::from_bytes(bytes.to_vec()));
                self.transform_item_id = None;
                self.preview = Some(PreviewState { item, image_handle });
            }
            Ok(None) => {}
            Err(err) => {
                self.status_banner = Some(format!("Preview error: {err}"));
            }
        }
        Task::none()
    }

    fn apply_item_transform(&mut self, item_id: i64, transform: TextTransform) -> Task<Message> {
        let item = match self.storage.get_item(item_id) {
            Ok(Some(item)) => item,
            Ok(None) => {
                self.transform_item_id = None;
                return Task::none();
            }
            Err(err) => {
                self.status_banner = Some(format!("Read error: {err}"));
                return Task::none();
            }
        };

        let Some(raw_text) = item
            .primary_text()
            .or_else(|| item.as_content().primary_html())
        else {
            self.status_banner = Some("Selected item has no text to transform.".to_string());
            return Task::none();
        };

        match apply_transform(&raw_text, transform) {
            Ok(transformed) => {
                if let Err(err) = self
                    .clipboard
                    .set_content(&ClipboardContent::from_text(transformed))
                {
                    self.status_banner = Some(format!("Copy failed: {err}"));
                    return Task::none();
                }
                self.transform_item_id = None;
                self.status_banner =
                    Some(format!("Copied transformed text ({}).", transform.label()));
                if self.config.auto_paste {
                    let task = self.hide_main_window();
                    secopy_platform::trigger_paste();
                    return task;
                }
                if self.config.hide_on_copy {
                    self.hide_main_window()
                } else {
                    Task::none()
                }
            }
            Err(err) => {
                self.status_banner = Some(err);
                Task::none()
            }
        }
    }

    fn capture_recorded_shortcut(&mut self, key: &Key, modifiers: Modifiers) {
        // Ignore bare modifier presses until a primary key is pressed.
        if matches!(
            key.as_ref(),
            Key::Named(
                Named::Control
                    | Named::Shift
                    | Named::Alt
                    | Named::AltGraph
                    | Named::Super
                    | Named::Meta
                    | Named::CapsLock
                    | Named::NumLock
            )
        ) {
            return;
        }

        let Some(key_name) = iced_key_to_hotkey_name(key) else {
            self.status_banner = Some(
                "Unsupported key. Press a modifier (Super/Ctrl/Alt/Shift) + A-Z, 0-9, F1-F12, or Space."
                    .to_string(),
            );
            return;
        };

        if !(modifiers.control() || modifiers.alt() || modifiers.shift() || modifiers.logo()) {
            self.status_banner = Some(
                "Include at least one modifier (Super, Ctrl, Alt, or Shift) with your key."
                    .to_string(),
            );
            return;
        }

        let spec = HotkeySpec {
            ctrl: modifiers.control(),
            alt: modifiers.alt(),
            shift: modifiers.shift(),
            super_key: modifiers.logo(),
            key: key_name,
        };
        self.recording_shortcut = false;
        self.shortcut_input = spec.to_display_string();
        self.apply_shortcut_input();
    }

    fn open_main_window(&mut self) -> Task<Message> {
        if self.config.theme == ThemeMode::System {
            system_theme::refresh();
        }
        if let Some(id) = self.main_window {
            return Task::batch([
                window::gain_focus(id),
                text_input::focus(self.search_input_id.clone()),
            ]);
        }

        self.visible_limit = INITIAL_VISIBLE_ITEMS;
        self.reload_active_tab();

        #[cfg(target_os = "linux")]
        let platform_specific = window::settings::PlatformSpecific {
            application_id: secopy_core::APP_ID.to_string(),
            ..Default::default()
        };
        #[cfg(not(target_os = "linux"))]
        let platform_specific = window::settings::PlatformSpecific::default();

        #[allow(clippy::cast_precision_loss)]
        let settings = window::Settings {
            size: Size::new(
                self.config.window_width as f32,
                self.config.window_height as f32,
            ),
            min_size: Some(Size::new(480.0, 380.0)),
            icon: load_window_icon(),
            exit_on_close_request: false,
            platform_specific,
            ..Default::default()
        };

        let (id, open_task) = window::open(settings);
        self.main_window = Some(id);
        open_task.map(Message::WindowOpened)
    }

    fn hide_main_window(&mut self) -> Task<Message> {
        if let Some(id) = self.main_window.take() {
            if self.focused_window == Some(id) {
                self.focused_window = None;
            }
            self.release_ui_cache();
            window::close(id)
        } else {
            Task::none()
        }
    }

    fn toggle_main_window(&mut self) -> Task<Message> {
        if self.main_window.is_some() {
            self.hide_main_window()
        } else {
            self.open_main_window()
        }
    }

    fn sync_tray(&self) {
        let recent: Vec<TrayMenuEntry> = self
            .storage
            .default_tab()
            .and_then(|t| self.storage.list_item_summaries(t.id, TRAY_RECENT_COUNT))
            .unwrap_or_default()
            .into_iter()
            .map(|item| {
                let is_protected = item.is_sensitive || item.is_encrypted;
                let label = if is_protected {
                    "••••••••".to_string()
                } else {
                    item.preview_text.replace('\n', " ").trim().to_string()
                };
                TrayMenuEntry {
                    id: item.id,
                    label,
                    is_protected,
                }
            })
            .collect();

        self.tray.update_state(
            self.config.monitoring_enabled,
            self.has_vault,
            self.vault_unlocked,
            recent,
        );
    }

    fn save_config(&self) {
        if let Err(err) = self.config.save_to_path(&self.paths.config_file()) {
            warn!(error = %err, "failed to save configuration");
        }
    }
}

fn apply_quick_search_opacity(id: window::Id) -> Task<Message> {
    window::run_with_handle(id, |handle| {
        #[cfg(target_os = "linux")]
        {
            use window::raw_window_handle::RawWindowHandle;
            match handle.as_raw() {
                RawWindowHandle::Xlib(xlib) => {
                    secopy_platform::set_x11_window_opacity(
                        xlib.window as u32,
                        QUICK_SEARCH_OPACITY,
                    );
                }
                RawWindowHandle::Xcb(xcb) => {
                    secopy_platform::set_x11_window_opacity(xcb.window.get(), QUICK_SEARCH_OPACITY);
                }
                _ => {}
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = handle;
        }
    })
    .discard()
}

fn load_window_icon() -> Option<window::Icon> {
    let rgba = image::load_from_memory(APP_ICON_PNG).ok()?.to_rgba8();
    let (width, height) = rgba.dimensions();
    window::icon::from_rgba(rgba.into_raw(), width, height).ok()
}

fn build_thumbnail_handle(raw_bytes: &[u8]) -> Option<iced_image::Handle> {
    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let thumb = decoded.thumbnail(320, 140);
    let mut out = Cursor::new(Vec::new());
    thumb.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(iced_image::Handle::from_bytes(out.into_inner()))
}

fn format_relative_time(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - ts).num_seconds().max(0);
    if secs < 60 {
        "now".to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn format_expiry_countdown(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (expires_at - now).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{}s", secs / 60, secs % 60)
    }
}

fn compact_popup_preview(input: &str, max_chars: usize) -> String {
    let collapsed: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn highlighted_text<'a>(
    content: String,
    query: &str,
    size: f32,
    base_color: Color,
    highlight_color: Color,
) -> Element<'a, Message> {
    if query.trim().is_empty() || content.is_empty() {
        return text(content).size(size).color(base_color).into();
    }

    let mask = highlight_char_mask(&content, query);
    if !mask.iter().any(|&m| m) {
        return text(content).size(size).color(base_color).into();
    }

    let chars: Vec<char> = content.chars().collect();
    let mut spans: Vec<iced::widget::text::Span<'a, Message>> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let is_hit = mask[i];
        let start = i;
        while i < chars.len() && mask[i] == is_hit {
            i += 1;
        }
        let chunk: String = chars[start..i].iter().collect();
        let color = if is_hit { highlight_color } else { base_color };
        spans.push(span(chunk).color(color));
    }

    rich_text(spans).size(size).into()
}

fn iced_key_to_hotkey_name(key: &Key) -> Option<String> {
    match key.as_ref() {
        Key::Character(ch) => {
            let trimmed = ch.trim();
            if trimmed.len() == 1 {
                let c = trimmed.chars().next()?;
                if c.is_ascii_alphabetic() {
                    return Some(c.to_ascii_uppercase().to_string());
                }
                if c.is_ascii_digit() {
                    return Some(c.to_string());
                }
                return match c {
                    '/' => Some("Slash".to_string()),
                    '`' => Some("Grave".to_string()),
                    '-' => Some("Minus".to_string()),
                    '=' => Some("Equal".to_string()),
                    _ => None,
                };
            }
            None
        }
        Key::Named(named) => {
            let s = match named {
                Named::Space => "Space",
                Named::Tab => "Tab",
                Named::Enter => "Return",
                Named::Backspace => "Backspace",
                Named::Insert => "Insert",
                Named::Home => "Home",
                Named::End => "End",
                Named::PageUp => "PageUp",
                Named::PageDown => "PageDown",
                Named::F1 => "F1",
                Named::F2 => "F2",
                Named::F3 => "F3",
                Named::F4 => "F4",
                Named::F5 => "F5",
                Named::F6 => "F6",
                Named::F7 => "F7",
                Named::F8 => "F8",
                Named::F9 => "F9",
                Named::F10 => "F10",
                Named::F11 => "F11",
                Named::F12 => "F12",
                _ => return None,
            };
            Some(s.to_string())
        }
        Key::Unidentified => None,
    }
}
