// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::HashMap;
use std::io::Cursor;

use chrono::{DateTime, Utc};
use iced::keyboard::{self, key::Named, Key, Modifiers};
use iced::widget::{
    button, column, container, horizontal_space, image as iced_image, row, scrollable, text,
    text_editor, text_input, Column, Row,
};
use iced::window;
use iced::{Alignment, Color, Element, Length, Size, Subscription, Task, Theme};
use image::ImageFormat;
use secopy_core::model::format_byte_size;
use secopy_core::{
    AppConfig, AppPaths, ClipboardContent, ClipboardGuard, ClipboardItem, ContentKind, ItemFilter,
    Tab, ThemeMode, APP_NAME,
};
use secopy_ipc::{IpcCommand, IpcServerGuard};
use secopy_platform::{ClipboardHandle, ShortcutEvent, TrayEvent, TrayHandle, TrayMenuEntry};
use secopy_storage::Storage;
use tracing::{info, warn};

use crate::bridge::{AppEvent, EventBridge};
use crate::ui::style;

const MAX_DISPLAY_ITEMS: usize = 250;
const TRAY_RECENT_COUNT: usize = 5;

pub struct BootData {
    pub paths: AppPaths,
    pub config: AppConfig,
    pub storage: Storage,
    pub clipboard: ClipboardHandle,
    pub tray: TrayHandle,
    pub bridge: EventBridge,
    pub start_hidden: bool,
    pub ipc_guard: IpcServerGuard,
    pub runtime: tokio::runtime::Runtime,
}

#[derive(Debug, Clone)]
pub enum Message {
    Background(AppEvent),
    WindowCloseRequested(window::Id),
    WindowOpened(window::Id),
    SearchChanged(String),
    FilterKindChanged(Option<ContentKind>),
    SelectTab(i64),
    ToggleNewTabInput,
    NewTabNameChanged(String),
    CreateTabSubmitted,
    DeleteTab(i64),
    SelectItem(usize),
    CopyItem(i64),
    DeleteItem(i64),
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
    ToggleSettings,
    ToggleHideOnCopy,
    ClearActiveTab,
    KeyPressed(Key, Modifiers),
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

pub struct SecopyApp {
    paths: AppPaths,
    config: AppConfig,
    guard: ClipboardGuard,
    storage: Storage,
    clipboard: ClipboardHandle,
    tray: TrayHandle,
    bridge: EventBridge,
    _ipc_guard: IpcServerGuard,
    _runtime: tokio::runtime::Runtime,

    main_window: Option<window::Id>,
    search_input_id: text_input::Id,
    new_tab_input_id: text_input::Id,

    tabs: Vec<Tab>,
    active_tab_id: i64,
    items: Vec<ClipboardItem>,
    image_thumbs: HashMap<i64, iced_image::Handle>,

    filter: ItemFilter,
    selected_index: usize,
    editor: EditorState,
    show_settings: bool,
    creating_tab: bool,
    new_tab_name: String,
    status_banner: Option<String>,
}

impl SecopyApp {
    pub fn boot(data: BootData) -> (Self, Task<Message>) {
        let tabs = data.storage.list_tabs().unwrap_or_default();
        let active_tab_id = tabs
            .iter()
            .find(|t| t.is_default)
            .or_else(|| tabs.first())
            .map_or(1, |t| t.id);

        let guard = data.config.build_guard();
        let start_hidden = data.start_hidden || data.config.start_hidden;

        let mut app = Self {
            paths: data.paths,
            config: data.config,
            guard,
            storage: data.storage,
            clipboard: data.clipboard,
            tray: data.tray,
            bridge: data.bridge,
            _ipc_guard: data.ipc_guard,
            _runtime: data.runtime,
            main_window: None,
            search_input_id: text_input::Id::unique(),
            new_tab_input_id: text_input::Id::unique(),
            tabs,
            active_tab_id,
            items: Vec::new(),
            image_thumbs: HashMap::new(),
            filter: ItemFilter::default(),
            selected_index: 0,
            editor: EditorState::Closed,
            show_settings: false,
            creating_tab: false,
            new_tab_name: String::new(),
            status_banner: None,
        };

        app.reload_active_tab();
        app.sync_tray();

        let task = if start_hidden {
            info!("Secopy started hidden in system tray");
            Task::none()
        } else {
            app.open_main_window()
        };

        (app, task)
    }

    pub fn title(&self, _window: window::Id) -> String {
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
        let close_req = window::close_requests().map(Message::WindowCloseRequested);
        let keys =
            keyboard::on_key_press(|key, modifiers| Some(Message::KeyPressed(key, modifiers)));
        Subscription::batch([bg, close_req, keys])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Background(event) => self.handle_background_event(event),
            Message::WindowCloseRequested(id) => {
                if self.main_window == Some(id) {
                    self.main_window = None;
                    return window::close(id);
                }
                Task::none()
            }
            Message::WindowOpened(id) => {
                self.main_window = Some(id);
                text_input::focus(self.search_input_id.clone())
            }
            Message::SearchChanged(q) => {
                self.filter.query = q;
                self.selected_index = 0;
                Task::none()
            }
            Message::FilterKindChanged(kind) => {
                self.filter.kind = kind;
                self.selected_index = 0;
                Task::none()
            }
            Message::SelectTab(tab_id) => {
                self.active_tab_id = tab_id;
                self.selected_index = 0;
                self.editor = EditorState::Closed;
                self.reload_active_tab();
                Task::none()
            }
            Message::ToggleNewTabInput => {
                self.creating_tab = !self.creating_tab;
                self.new_tab_name.clear();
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
            Message::CreateTabSubmitted => {
                let name = self.new_tab_name.trim().to_string();
                if !name.is_empty() {
                    match self
                        .storage
                        .create_tab(&name, self.config.max_items_per_tab)
                    {
                        Ok(tab) => {
                            self.tabs = self.storage.list_tabs().unwrap_or_default();
                            self.active_tab_id = tab.id;
                            self.creating_tab = false;
                            self.new_tab_name.clear();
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
                Task::none()
            }
            Message::CopyItem(item_id) => self.copy_item_to_clipboard(item_id),
            Message::DeleteItem(item_id) => {
                if let Err(err) = self.storage.delete_item(item_id) {
                    self.status_banner = Some(format!("Delete failed: {err}"));
                } else {
                    self.image_thumbs.remove(&item_id);
                    self.reload_active_tab();
                    self.sync_tray();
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
                if let Some(item) = self.items.iter().find(|i| i.id == item_id) {
                    let initial = item.primary_text().unwrap_or_default();
                    self.editor = EditorState::EditingItem {
                        item_id,
                        content: text_editor::Content::with_text(&initial),
                    };
                }
                Task::none()
            }
            Message::StartNewItem => {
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
                            if let Err(err) =
                                self.storage.insert_or_bump(self.active_tab_id, &payload)
                            {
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
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.save_config();
                Task::none()
            }
            Message::ToggleSettings => {
                self.show_settings = !self.show_settings;
                Task::none()
            }
            Message::ToggleHideOnCopy => {
                self.config.hide_on_copy = !self.config.hide_on_copy;
                self.save_config();
                Task::none()
            }
            Message::ClearActiveTab => {
                if let Err(err) = self.storage.clear_tab(self.active_tab_id) {
                    self.status_banner = Some(format!("Clear failed: {err}"));
                } else {
                    self.image_thumbs.clear();
                    self.reload_active_tab();
                    self.sync_tray();
                }
                Task::none()
            }
            Message::KeyPressed(key, modifiers) => self.handle_key_press(&key, modifiers),
        }
    }

    pub fn view(&self, _window: window::Id) -> Element<'_, Message> {
        let p = style::palette(self.config.theme);
        let filtered = self.filtered_items();

        let header = self.view_header(p);
        let tab_bar = self.view_tab_bar(p);
        let filter_bar = self.view_filter_bar(p, filtered.len());

        let mut body = Column::new()
            .spacing(10)
            .padding(14)
            .push(header)
            .push(tab_bar)
            .push(filter_bar);

        if let Some(banner) = &self.status_banner {
            body = body.push(
                container(text(banner).size(13).color(p.warning))
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(style::badge_container(p.warning)),
            );
        }

        if self.clipboard.backend_name() == "noop" {
            body = body.push(
                container(
                    text("Clipboard monitoring inactive: on GNOME Wayland, enable assets/gnome-extension (secopy-clipboard@abusyafii.github.io).")
                        .size(12)
                        .color(p.warning),
                )
                .padding([8, 12])
                .width(Length::Fill)
                .style(style::badge_container(p.warning)),
            );
        }

        if self.show_settings {
            body = body.push(self.view_settings_panel(p));
        }

        if !matches!(self.editor, EditorState::Closed) {
            body = body.push(self.view_editor_panel(p));
        }

        body = body.push(self.view_item_list(p, &filtered));
        body = body.push(Self::view_footer(p));

        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::root_container(self.config.theme))
            .into()
    }

    fn view_header(&self, p: style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let status_color = if self.config.monitoring_enabled {
            p.accent
        } else {
            p.warning
        };
        let status_label = if self.config.monitoring_enabled {
            "Monitoring"
        } else {
            "Paused"
        };

        let search = text_input("Search clipboard history... (Ctrl+F)", &self.filter.query)
            .id(self.search_input_id.clone())
            .on_input(Message::SearchChanged)
            .padding([8, 12])
            .size(14)
            .width(Length::Fill);

        row![
            text(APP_NAME).size(18).color(p.accent),
            search,
            button(text(status_label).size(12).color(status_color))
                .padding([6, 10])
                .style(style::subtle_button(mode))
                .on_press(Message::ToggleMonitoring),
            button(text("+ Item").size(12))
                .padding([6, 10])
                .style(style::subtle_button(mode))
                .on_press(Message::StartNewItem),
            button(
                text(if self.config.theme == ThemeMode::Dark {
                    "Light"
                } else {
                    "Dark"
                })
                .size(12)
            )
            .padding([6, 10])
            .style(style::subtle_button(mode))
            .on_press(Message::ToggleTheme),
            button(text("Settings").size(12))
                .padding([6, 10])
                .style(style::subtle_button(mode))
                .on_press(Message::ToggleSettings),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    fn view_tab_bar(&self, p: style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let mut tabs_row = Row::new().spacing(6).align_y(Alignment::Center);

        for tab in &self.tabs {
            let active = tab.id == self.active_tab_id;
            tabs_row = tabs_row.push(
                button(text(&tab.name).size(13))
                    .padding([5, 12])
                    .style(style::tab_button(mode, active))
                    .on_press(Message::SelectTab(tab.id)),
            );
            if active && !tab.is_default {
                tabs_row = tabs_row.push(
                    button(text("×").size(12))
                        .padding([5, 8])
                        .style(style::danger_button(mode))
                        .on_press(Message::DeleteTab(tab.id)),
                );
            }
        }

        if self.creating_tab {
            tabs_row = tabs_row.push(
                text_input("New tab name...", &self.new_tab_name)
                    .id(self.new_tab_input_id.clone())
                    .on_input(Message::NewTabNameChanged)
                    .on_submit(Message::CreateTabSubmitted)
                    .padding([4, 8])
                    .size(13)
                    .width(Length::Fixed(140.0)),
            );
            tabs_row = tabs_row.push(
                button(text("Add").size(12))
                    .padding([5, 10])
                    .style(style::tab_button(mode, true))
                    .on_press(Message::CreateTabSubmitted),
            );
        }

        tabs_row = tabs_row.push(
            button(text(if self.creating_tab { "Cancel" } else { "+ Tab" }).size(12))
                .padding([5, 10])
                .style(style::subtle_button(mode))
                .on_press(Message::ToggleNewTabInput),
        );

        tabs_row = tabs_row.push(horizontal_space());
        tabs_row = tabs_row.push(
            button(text("Clear Tab").size(12))
                .padding([5, 10])
                .style(style::danger_button(mode))
                .on_press(Message::ClearActiveTab),
        );

        container(tabs_row)
            .width(Length::Fill)
            .padding([4, 0])
            .style(move |_| container::Style {
                text_color: Some(p.text_primary),
                ..Default::default()
            })
            .into()
    }

    fn view_filter_bar(&self, p: style::Palette, visible_count: usize) -> Element<'_, Message> {
        let mode = self.config.theme;
        let filter_btn = |label: &'static str, kind: Option<ContentKind>| {
            let active = self.filter.kind == kind;
            button(text(label).size(12))
                .padding([4, 10])
                .style(style::tab_button(mode, active))
                .on_press(Message::FilterKindChanged(kind))
        };

        row![
            filter_btn("All", None),
            filter_btn("Text", Some(ContentKind::Text)),
            filter_btn("Images", Some(ContentKind::Image)),
            filter_btn("HTML", Some(ContentKind::Html)),
            horizontal_space(),
            text(format!("{visible_count} items"))
                .size(12)
                .color(p.text_muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    }

    fn view_settings_panel(&self, p: style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let panel = column![
            row![
                text("Settings & Diagnostics")
                    .size(14)
                    .color(p.text_primary),
                horizontal_space(),
                button(text("Close").size(12))
                    .padding([4, 10])
                    .style(style::subtle_button(mode))
                    .on_press(Message::ToggleSettings),
            ]
            .align_y(Alignment::Center),
            row![
                text(format!("Backend: {}", self.clipboard.backend_name()))
                    .size(12)
                    .color(p.text_muted),
                text("•").size(12).color(p.text_muted),
                text(format!("Shortcut: {}", self.config.toggle_shortcut))
                    .size(12)
                    .color(p.text_muted),
                text("•").size(12).color(p.text_muted),
                text(format!("Max items/tab: {}", self.config.max_items_per_tab))
                    .size(12)
                    .color(p.text_muted),
            ]
            .spacing(8),
            row![
                button(
                    text(if self.config.hide_on_copy {
                        "Hide window after copy: ON"
                    } else {
                        "Hide window after copy: OFF"
                    })
                    .size(12)
                )
                .padding([5, 10])
                .style(style::subtle_button(mode))
                .on_press(Message::ToggleHideOnCopy),
                text(format!("DB: {}", self.paths.database_file().display()))
                    .size(11)
                    .color(p.text_muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        container(panel)
            .padding(12)
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_editor_panel(&self, p: style::Palette) -> Element<'_, Message> {
        let mode = self.config.theme;
        let (title, content) = match &self.editor {
            EditorState::EditingItem { content, .. } => ("Edit Clipboard Item", content),
            EditorState::CreatingNew { content } => ("New Text Item", content),
            EditorState::Closed => return column![].into(),
        };

        let editor_widget = text_editor(content)
            .on_action(Message::EditorAction)
            .height(Length::Fixed(130.0));

        let panel = column![
            row![
                text(title).size(14).color(p.accent),
                horizontal_space(),
                button(text("Cancel (Esc)").size(12))
                    .padding([5, 10])
                    .style(style::subtle_button(mode))
                    .on_press(Message::CancelEditor),
                button(text("Save").size(12))
                    .padding([5, 12])
                    .style(style::tab_button(mode, true))
                    .on_press(Message::SaveEditor),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            editor_widget,
        ]
        .spacing(8);

        container(panel)
            .padding(12)
            .width(Length::Fill)
            .style(style::surface_container(mode))
            .into()
    }

    fn view_item_list<'a>(
        &'a self,
        p: style::Palette,
        filtered: &[&'a ClipboardItem],
    ) -> Element<'a, Message> {
        let mode = self.config.theme;

        if filtered.is_empty() {
            let empty_msg = if self.filter.is_empty() {
                "No clipboard entries yet. Copy text or an image anywhere to capture it."
            } else {
                "No items match your current filter."
            };
            return container(text(empty_msg).size(14).color(p.text_muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into();
        }

        let mut list = Column::new().spacing(8).width(Length::Fill);

        for (idx, item) in filtered.iter().enumerate() {
            let selected = idx == self.selected_index;
            let badge_color = match item.kind {
                ContentKind::Text => p.accent,
                ContentKind::Image => Color::from_rgb8(0x38, 0xBD, 0xF8),
                ContentKind::Html => Color::from_rgb8(0xA7, 0x8B, 0xFA),
                ContentKind::Other => p.text_muted,
            };

            let index_label = if idx < 9 {
                format!("#{}", idx + 1)
            } else {
                format!("{}", idx + 1)
            };

            let mut meta_row = row![
                container(text(index_label).size(11))
                    .padding([2, 6])
                    .style(style::badge_container(p.text_muted)),
                container(text(item.kind.badge_label()).size(11))
                    .padding([2, 6])
                    .style(style::badge_container(badge_color)),
                text(format_byte_size(item.byte_size))
                    .size(11)
                    .color(p.text_muted),
                text("•").size(11).color(p.text_muted),
                text(format_relative_time(item.updated_at))
                    .size(11)
                    .color(p.text_muted),
                horizontal_space(),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            // Quick action buttons for the selected row (keeps unselected rows visually calm).
            if selected {
                meta_row = meta_row
                    .push(
                        button(text("Copy").size(11))
                            .padding([3, 8])
                            .style(style::tab_button(mode, true))
                            .on_press(Message::CopyItem(item.id)),
                    )
                    .push(
                        button(text("Edit").size(11))
                            .padding([3, 8])
                            .style(style::subtle_button(mode))
                            .on_press(Message::StartEditItem(item.id)),
                    )
                    .push(
                        button(text("↑").size(11))
                            .padding([3, 6])
                            .style(style::subtle_button(mode))
                            .on_press(Message::MoveItemUp(item.id)),
                    )
                    .push(
                        button(text("↓").size(11))
                            .padding([3, 6])
                            .style(style::subtle_button(mode))
                            .on_press(Message::MoveItemDown(item.id)),
                    );

                if let Some(other_tab) = self.tabs.iter().find(|t| t.id != self.active_tab_id) {
                    meta_row = meta_row.push(
                        button(text(format!("→ {}", other_tab.name)).size(11))
                            .padding([3, 8])
                            .style(style::subtle_button(mode))
                            .on_press(Message::MoveItemToTab(item.id, other_tab.id)),
                    );
                }

                meta_row = meta_row.push(
                    button(text("Del").size(11))
                        .padding([3, 8])
                        .style(style::danger_button(mode))
                        .on_press(Message::DeleteItem(item.id)),
                );
            }

            let mut card_content = Column::new().spacing(6).push(meta_row);

            if let Some(handle) = self.image_thumbs.get(&item.id) {
                card_content = card_content.push(
                    iced_image(handle.clone())
                        .height(Length::Fixed(110.0))
                        .content_fit(iced::ContentFit::Contain),
                );
            } else {
                card_content =
                    card_content.push(text(&item.preview_text).size(13).color(p.text_primary));
            }

            let card = button(
                container(card_content)
                    .padding([10, 12])
                    .width(Length::Fill)
                    .style(style::card_container(mode, selected)),
            )
            .padding(0)
            .width(Length::Fill)
            .style(|_, _| button::Style {
                background: None,
                ..Default::default()
            })
            .on_press(if selected {
                Message::CopyItem(item.id)
            } else {
                Message::SelectItem(idx)
            });

            list = list.push(card);
        }

        scrollable(list)
            .height(Length::Fill)
            .width(Length::Fill)
            .into()
    }

    fn view_footer(p: style::Palette) -> Element<'static, Message> {
        row![
            text("Enter: Copy  •  ↑/↓: Navigate  •  Ctrl+1..9: Quick Copy  •  F2: Edit  •  Del: Delete  •  Esc: Hide")
                .size(11)
                .color(p.text_muted),
        ]
        .align_y(Alignment::Center)
        .into()
    }

    fn handle_background_event(&mut self, event: AppEvent) -> Task<Message> {
        match event {
            AppEvent::ClipboardChanged(content) => {
                if !self.config.monitoring_enabled {
                    return Task::none();
                }
                let Some(sanitized) = self.guard.sanitize(content) else {
                    return Task::none();
                };
                let target_tab_id = self
                    .storage
                    .default_tab()
                    .map_or(self.active_tab_id, |t| t.id);

                match self.storage.insert_or_bump(target_tab_id, &sanitized) {
                    Ok(item) => {
                        if item.tab_id == self.active_tab_id {
                            self.reload_active_tab();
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
                TrayEvent::ToggleWindow => self.toggle_main_window(),
                TrayEvent::ToggleMonitoring => self.update(Message::ToggleMonitoring),
                TrayEvent::SelectRecentItem(id) => self.copy_item_to_clipboard(id),
                TrayEvent::Quit => iced::exit(),
            },
            AppEvent::Shortcut(ShortcutEvent::ToggleWindow) => self.toggle_main_window(),
            AppEvent::Ipc(cmd) => match cmd {
                IpcCommand::Toggle => self.toggle_main_window(),
                IpcCommand::Show => self.open_main_window(),
                IpcCommand::Hide => self.hide_main_window(),
                IpcCommand::Pause => {
                    self.config.monitoring_enabled = false;
                    self.save_config();
                    self.sync_tray();
                    Task::none()
                }
                IpcCommand::Resume => {
                    self.config.monitoring_enabled = true;
                    self.save_config();
                    self.sync_tray();
                    Task::none()
                }
                IpcCommand::Quit => iced::exit(),
                IpcCommand::Ping => Task::none(),
            },
        }
    }

    fn handle_key_press(&mut self, key: &Key, modifiers: Modifiers) -> Task<Message> {
        if !matches!(self.editor, EditorState::Closed) {
            if *key == Key::Named(Named::Escape) {
                self.editor = EditorState::Closed;
            }
            return Task::none();
        }

        match key.as_ref() {
            Key::Named(Named::Escape) => {
                if self.show_settings {
                    self.show_settings = false;
                    Task::none()
                } else if !self.filter.query.is_empty() {
                    self.filter.query.clear();
                    self.selected_index = 0;
                    Task::none()
                } else {
                    self.hide_main_window()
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
                if self.creating_tab {
                    return Task::none();
                }
                if let Some(item) = self.filtered_items().get(self.selected_index) {
                    let id = item.id;
                    return self.copy_item_to_clipboard(id);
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
                            return self.copy_item_to_clipboard(id);
                        }
                    }
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn filtered_items(&self) -> Vec<&ClipboardItem> {
        self.items
            .iter()
            .filter(|item| self.filter.matches(item))
            .collect()
    }

    fn reload_active_tab(&mut self) {
        self.items = self
            .storage
            .list_items(self.active_tab_id, MAX_DISPLAY_ITEMS)
            .unwrap_or_default();

        // Generate cached PNG thumbnails for image entries.
        for item in &self.items {
            if item.kind == ContentKind::Image && !self.image_thumbs.contains_key(&item.id) {
                if let Some((_, bytes)) = item.primary_image() {
                    if let Some(thumb) = build_thumbnail_handle(bytes) {
                        self.image_thumbs.insert(item.id, thumb);
                    }
                }
            }
        }

        let max_idx = self.filtered_items().len().saturating_sub(1);
        self.selected_index = self.selected_index.min(max_idx);
    }

    fn copy_item_to_clipboard(&mut self, item_id: i64) -> Task<Message> {
        let item = match self.storage.get_item(item_id) {
            Ok(Some(item)) => item,
            Ok(None) => return Task::none(),
            Err(err) => {
                self.status_banner = Some(format!("Read error: {err}"));
                return Task::none();
            }
        };

        if let Err(err) = self.clipboard.set_content(&item.as_content()) {
            self.status_banner = Some(format!("Copy failed: {err}"));
            return Task::none();
        }

        self.status_banner = None;
        if self.config.hide_on_copy {
            self.hide_main_window()
        } else {
            Task::none()
        }
    }

    fn open_main_window(&mut self) -> Task<Message> {
        if let Some(id) = self.main_window {
            return Task::batch([
                window::gain_focus(id),
                text_input::focus(self.search_input_id.clone()),
            ]);
        }

        #[allow(clippy::cast_precision_loss)]
        let settings = window::Settings {
            size: Size::new(
                self.config.window_width as f32,
                self.config.window_height as f32,
            ),
            min_size: Some(Size::new(480.0, 380.0)),
            exit_on_close_request: false,
            ..Default::default()
        };

        let (id, open_task) = window::open(settings);
        self.main_window = Some(id);
        open_task.map(Message::WindowOpened)
    }

    fn hide_main_window(&mut self) -> Task<Message> {
        if let Some(id) = self.main_window.take() {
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
            .and_then(|t| self.storage.list_items(t.id, TRAY_RECENT_COUNT))
            .unwrap_or_default()
            .into_iter()
            .map(|item| {
                let single_line = item.preview_text.replace('\n', " ");
                let label: String = single_line.chars().take(48).collect();
                TrayMenuEntry { id: item.id, label }
            })
            .collect();

        self.tray
            .update_state(self.config.monitoring_enabled, recent);
    }

    fn save_config(&self) {
        if let Err(err) = self.config.save_to_path(&self.paths.config_file()) {
            warn!(error = %err, "failed to save configuration");
        }
    }
}

fn build_thumbnail_handle(raw_bytes: &[u8]) -> Option<iced_image::Handle> {
    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let thumb = decoded.thumbnail(320, 140);
    let mut out = Cursor::new(Vec::new());
    thumb.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(iced_image::Handle::from_bytes(out.into_inner()))
}

fn format_relative_time(ts: DateTime<Utc>) -> String {
    let secs = (Utc::now() - ts).num_seconds().max(0);
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}
