// SPDX-License-Identifier: GPL-3.0-or-later

use std::env;
use std::process::Command;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use secopy_core::HotkeySpec;
use tokio::sync::mpsc;
use tracing::{info, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::traits::{
    NoopShortcut, ShortcutController, ShortcutEvent, ShortcutHandle, ShortcutStatus,
};

const QUICK_SEARCH_SHORTCUT_ID: &str = "quick-search-secopy";
const GNOME_MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const GNOME_CUSTOM_KEYBINDINGS_KEY: &str = "custom-keybindings";
const GNOME_SECOPY_BINDING_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/secopy-search/";
const GNOME_CUSTOM_SCHEMA_PREFIX: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";

pub fn spawn_global_shortcut(
    preferred_trigger: &str,
    tx: mpsc::UnboundedSender<ShortcutEvent>,
) -> ShortcutHandle {
    let spec = HotkeySpec::parse_or_default(preferred_trigger);
    let is_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"));
    let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

    // 1. GNOME (Wayland & X11, GNOME 42–50): register a managed custom keybinding via gsettings.
    // This works reliably across Ubuntu 22.04+ (GNOME 42+) even when xdg-desktop-portal-gnome
    // does not expose org.freedesktop.portal.GlobalShortcuts.
    if is_gnome_desktop() {
        match GnomeShortcutController::try_register(&spec) {
            Ok(controller) => {
                info!(
                    binding = %spec,
                    gnome = %spec.to_gnome_binding(),
                    "registered GNOME custom global shortcut"
                );
                return ShortcutHandle::new(Arc::new(controller));
            }
            Err(err) => {
                warn!(
                    error = %err,
                    "GNOME gsettings custom shortcut unavailable; trying fallback backend"
                );
            }
        }
    }

    // 2. Non-GNOME Wayland (KDE Plasma, Hyprland, COSMIC, etc.): XDG Desktop Portal GlobalShortcuts.
    if is_wayland {
        let controller = Arc::new(PortalShortcutController::spawn(spec, tx));
        return ShortcutHandle::new(controller);
    }

    // 3. Pure X11 session: dynamic x11rb root-window key grab.
    if has_x11 {
        match X11ShortcutController::try_spawn(&spec, tx) {
            Ok(controller) => return ShortcutHandle::new(Arc::new(controller)),
            Err(err) => {
                warn!(error = %err, "X11 global shortcut unavailable");
            }
        }
    }

    ShortcutHandle::new(Arc::new(NoopShortcut::new(
        spec.to_display_string(),
        "Bind `secopy search` in your desktop keyboard settings.",
    )))
}

fn is_gnome_desktop() -> bool {
    env::var("XDG_CURRENT_DESKTOP").is_ok_and(|val| {
        val.split(':')
            .any(|part| part.eq_ignore_ascii_case("gnome"))
    })
}

// -----------------------------------------------------------------------------
// Backend 1: GNOME gsettings Custom Keybinding (GNOME 42–50, Wayland & X11)
// -----------------------------------------------------------------------------

struct GnomeShortcutController {
    command: String,
    status: Mutex<ShortcutStatus>,
}

impl GnomeShortcutController {
    fn try_register(spec: &HotkeySpec) -> std::result::Result<Self, String> {
        let command = resolve_secopy_search_command();
        apply_gnome_custom_keybinding(spec, &command)?;
        let status = ShortcutStatus::active(
            "GNOME Shortcuts",
            spec.to_display_string(),
            format!(
                "Registered in GNOME Custom Shortcuts ({})",
                spec.to_gnome_binding()
            ),
        );
        Ok(Self {
            command,
            status: Mutex::new(status),
        })
    }
}

impl ShortcutController for GnomeShortcutController {
    fn status(&self) -> ShortcutStatus {
        self.status.lock().map_or_else(
            |_| ShortcutStatus::inactive("GNOME Shortcuts", "", "Status unavailable"),
            |g| g.clone(),
        )
    }

    fn update_shortcut(&self, spec: &HotkeySpec) -> std::result::Result<ShortcutStatus, String> {
        apply_gnome_custom_keybinding(spec, &self.command)?;
        let next = ShortcutStatus::active(
            "GNOME Shortcuts",
            spec.to_display_string(),
            format!(
                "Registered in GNOME Custom Shortcuts ({})",
                spec.to_gnome_binding()
            ),
        );
        if let Ok(mut guard) = self.status.lock() {
            *guard = next.clone();
        }
        info!(
            binding = %spec,
            gnome = %spec.to_gnome_binding(),
            "updated GNOME custom global shortcut"
        );
        Ok(next)
    }
}

fn resolve_secopy_search_command() -> String {
    let exe = env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(ToString::to_string))
        .unwrap_or_else(|| "secopy".to_string());
    format_search_command(&exe)
}

fn format_search_command(exe_path: &str) -> String {
    if exe_path.contains(char::is_whitespace) {
        let escaped = exe_path.replace('\'', "'\\''");
        format!("'{escaped}' search")
    } else {
        format!("{exe_path} search")
    }
}

fn apply_gnome_custom_keybinding(
    spec: &HotkeySpec,
    command: &str,
) -> std::result::Result<(), String> {
    let current_output = Command::new("gsettings")
        .args(["get", GNOME_MEDIA_KEYS_SCHEMA, GNOME_CUSTOM_KEYBINDINGS_KEY])
        .output()
        .map_err(|err| format!("failed to execute gsettings: {err}"))?;

    if !current_output.status.success() {
        let stderr = String::from_utf8_lossy(&current_output.stderr);
        return Err(format!(
            "gsettings get custom-keybindings failed: {}",
            stderr.trim()
        ));
    }

    let current_raw = String::from_utf8_lossy(&current_output.stdout);
    let updated_paths = merge_custom_keybinding_path(
        &parse_gsettings_string_array(&current_raw),
        GNOME_SECOPY_BINDING_PATH,
    );
    let relocatable = format!("{GNOME_CUSTOM_SCHEMA_PREFIX}:{GNOME_SECOPY_BINDING_PATH}");

    run_gsettings_set(&relocatable, "name", "Secopy Quick Search")?;
    run_gsettings_set(&relocatable, "command", command)?;
    run_gsettings_set(&relocatable, "binding", &spec.to_gnome_binding())?;

    let formatted_array = format_gsettings_string_array(&updated_paths);
    run_gsettings_set(
        GNOME_MEDIA_KEYS_SCHEMA,
        GNOME_CUSTOM_KEYBINDINGS_KEY,
        &formatted_array,
    )?;

    Ok(())
}

fn run_gsettings_set(schema: &str, key: &str, value: &str) -> std::result::Result<(), String> {
    let out = Command::new("gsettings")
        .args(["set", schema, key, value])
        .output()
        .map_err(|err| format!("failed to execute gsettings set {key}: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("gsettings set {key} failed: {}", stderr.trim()));
    }
    Ok(())
}

fn parse_gsettings_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("@as").unwrap_or(trimmed).trim();
    let inner = stripped
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(stripped)
        .trim();

    if inner.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for part in inner.split(',') {
        let item = part.trim().trim_matches('\'').trim_matches('"').trim();
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out
}

fn merge_custom_keybinding_path(existing: &[String], target: &str) -> Vec<String> {
    let mut merged: Vec<String> = Vec::with_capacity(existing.len() + 1);
    let mut found = false;
    for path in existing {
        if path == target {
            found = true;
        }
        if !merged.iter().any(|p| p == path) {
            merged.push(path.clone());
        }
    }
    if !found {
        merged.push(target.to_string());
    }
    merged
}

fn format_gsettings_string_array(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|item| format!("'{}'", item.replace('\'', "\\'")))
        .collect();
    format!("[{}]", quoted.join(", "))
}

// -----------------------------------------------------------------------------
// Backend 2: XDG Desktop Portal GlobalShortcuts (Wayland non-GNOME / GNOME 48+)
// -----------------------------------------------------------------------------

struct PortalShortcutController {
    status: Arc<Mutex<ShortcutStatus>>,
    tx: mpsc::UnboundedSender<ShortcutEvent>,
    runtime: tokio::runtime::Handle,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl PortalShortcutController {
    fn spawn(spec: HotkeySpec, tx: mpsc::UnboundedSender<ShortcutEvent>) -> Self {
        let status = Arc::new(Mutex::new(ShortcutStatus::inactive(
            "XDG Portal",
            spec.to_display_string(),
            "Connecting to XDG Desktop Portal GlobalShortcuts…",
        )));
        let runtime = tokio::runtime::Handle::current();
        let handle = spawn_portal_task(&runtime, spec, tx.clone(), Arc::clone(&status));
        Self {
            status,
            tx,
            runtime,
            task: Mutex::new(Some(handle)),
        }
    }
}

impl ShortcutController for PortalShortcutController {
    fn status(&self) -> ShortcutStatus {
        self.status.lock().map_or_else(
            |_| ShortcutStatus::inactive("XDG Portal", "", "Status unavailable"),
            |g| g.clone(),
        )
    }

    fn update_shortcut(&self, spec: &HotkeySpec) -> std::result::Result<ShortcutStatus, String> {
        if let Ok(mut guard) = self.task.lock() {
            if let Some(prev) = guard.take() {
                prev.abort();
            }
            let next = ShortcutStatus::active(
                "XDG Portal",
                spec.to_display_string(),
                format!(
                    "Requested XDG Portal trigger ({})",
                    spec.to_xdg_portal_trigger()
                ),
            );
            if let Ok(mut st) = self.status.lock() {
                *st = next.clone();
            }
            *guard = Some(spawn_portal_task(
                &self.runtime,
                spec.clone(),
                self.tx.clone(),
                Arc::clone(&self.status),
            ));
            return Ok(next);
        }
        Err("Failed to acquire portal shortcut task lock.".to_string())
    }
}

fn spawn_portal_task(
    runtime: &tokio::runtime::Handle,
    spec: HotkeySpec,
    tx: mpsc::UnboundedSender<ShortcutEvent>,
    status: Arc<Mutex<ShortcutStatus>>,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(async move {
        if let Err(err) = run_portal_shortcut(&spec, tx, Arc::clone(&status)).await {
            warn!(error = %err, "XDG Desktop Portal GlobalShortcuts unavailable");
            if let Ok(mut guard) = status.lock() {
                *guard = ShortcutStatus::inactive(
                    "XDG Portal",
                    spec.to_display_string(),
                    "Portal unavailable — bind `secopy search` in desktop keyboard settings.",
                );
            }
        }
    })
}

async fn run_portal_shortcut(
    spec: &HotkeySpec,
    tx: mpsc::UnboundedSender<ShortcutEvent>,
    status: Arc<Mutex<ShortcutStatus>>,
) -> std::result::Result<(), ashpd::Error> {
    use futures_util_compat::StreamNext;

    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session().await?;
    let trigger = spec.to_xdg_portal_trigger();

    let shortcut = NewShortcut::new(QUICK_SEARCH_SHORTCUT_ID, "Quick Search clipboard history")
        .preferred_trigger(Some(trigger.as_str()));

    let _ = portal.bind_shortcuts(&session, &[shortcut], None).await?;
    info!(
        trigger = %trigger,
        display = %spec,
        "registered XDG Portal global shortcut"
    );
    if let Ok(mut guard) = status.lock() {
        *guard = ShortcutStatus::active(
            "XDG Portal",
            spec.to_display_string(),
            format!("Active via XDG Portal ({trigger})"),
        );
    }

    let mut activated = portal.receive_activated().await?;
    while let Some(event) = activated.next_item().await {
        if event.shortcut_id() == QUICK_SEARCH_SHORTCUT_ID
            && tx.send(ShortcutEvent::ToggleQuickSearch).is_err()
        {
            break;
        }
    }
    Ok(())
}

/// Minimal stream adapter using `std::future::poll_fn` so we don't need an extra `futures` dependency.
mod futures_util_compat {
    use std::future::poll_fn;
    use std::pin::Pin;

    pub trait StreamNext<T> {
        async fn next_item(&mut self) -> Option<T>;
    }

    impl<S, T> StreamNext<T> for S
    where
        S: ashpd::zbus::export::futures_core::Stream<Item = T> + Unpin,
    {
        async fn next_item(&mut self) -> Option<T> {
            poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
        }
    }
}

// -----------------------------------------------------------------------------
// Backend 3: Native X11 Dynamic Key Grab (x11rb)
// -----------------------------------------------------------------------------

struct X11GrabState {
    keycode: u8,
    mods: ModMask,
    status: ShortcutStatus,
}

struct X11ShortcutController {
    conn: Arc<RustConnection>,
    root: u32,
    active_keycode: Arc<AtomicU8>,
    state: Mutex<X11GrabState>,
}

impl X11ShortcutController {
    fn try_spawn(
        spec: &HotkeySpec,
        tx: mpsc::UnboundedSender<ShortcutEvent>,
    ) -> std::result::Result<Self, String> {
        let (conn, screen_num) = RustConnection::connect(None)
            .map_err(|err| format!("cannot connect to X server: {err}"))?;
        let conn = Arc::new(conn);
        let root = conn.setup().roots[screen_num].root;

        let (keycode, mods) = resolve_x11_grab(&conn, spec)?;
        grab_x11_key_variants(&conn, root, keycode, mods)?;

        let active_keycode = Arc::new(AtomicU8::new(keycode));
        let listener_conn = Arc::clone(&conn);
        let listener_keycode = Arc::clone(&active_keycode);

        let _ = thread::Builder::new()
            .name("secopy-x11-shortcut".to_string())
            .spawn(move || {
                while let Ok(event) = listener_conn.wait_for_event() {
                    if let Event::KeyPress(kp) = event {
                        let expected = listener_keycode.load(Ordering::Relaxed);
                        if expected != 0
                            && kp.detail == expected
                            && tx.send(ShortcutEvent::ToggleQuickSearch).is_err()
                        {
                            break;
                        }
                    }
                }
            });

        info!(binding = %spec, keycode, "registered X11 global shortcut");
        let status = ShortcutStatus::active(
            "X11",
            spec.to_display_string(),
            format!("Active via X11 global key grab ({spec})"),
        );

        Ok(Self {
            conn,
            root,
            active_keycode,
            state: Mutex::new(X11GrabState {
                keycode,
                mods,
                status,
            }),
        })
    }
}

impl ShortcutController for X11ShortcutController {
    fn status(&self) -> ShortcutStatus {
        self.state.lock().map_or_else(
            |_| ShortcutStatus::inactive("X11", "", "Status unavailable"),
            |g| g.status.clone(),
        )
    }

    fn update_shortcut(&self, spec: &HotkeySpec) -> std::result::Result<ShortcutStatus, String> {
        let (new_keycode, new_mods) = resolve_x11_grab(&self.conn, spec)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "X11 shortcut lock poisoned".to_string())?;

        ungrab_x11_key_variants(&self.conn, self.root, guard.keycode, guard.mods);
        grab_x11_key_variants(&self.conn, self.root, new_keycode, new_mods)?;

        guard.keycode = new_keycode;
        guard.mods = new_mods;
        self.active_keycode.store(new_keycode, Ordering::Relaxed);
        guard.status = ShortcutStatus::active(
            "X11",
            spec.to_display_string(),
            format!("Active via X11 global key grab ({spec})"),
        );
        info!(binding = %spec, keycode = new_keycode, "updated X11 global shortcut");
        Ok(guard.status.clone())
    }
}

fn resolve_x11_grab(
    conn: &RustConnection,
    spec: &HotkeySpec,
) -> std::result::Result<(u8, ModMask), String> {
    let target_keysym = spec
        .x11_keysym()
        .ok_or_else(|| format!("Key '{}' cannot be mapped to an X11 keysym.", spec.key))?;

    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);
    let mapping = conn
        .get_keyboard_mapping(min_kc, count)
        .map_err(|err| format!("X11 get_keyboard_mapping failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 keyboard mapping reply failed: {err}"))?;

    let per_key = usize::from(mapping.keysyms_per_keycode);
    let mut found_keycode: Option<u8> = None;
    if per_key > 0 {
        for (offset, chunk) in mapping.keysyms.chunks(per_key).enumerate() {
            if chunk.contains(&target_keysym) {
                if let Ok(kc) = u8::try_from(usize::from(min_kc) + offset) {
                    found_keycode = Some(kc);
                    break;
                }
            }
        }
    }

    let keycode = found_keycode.ok_or_else(|| {
        format!(
            "Could not resolve X11 keycode for '{}' in the active keyboard layout.",
            spec.key
        )
    })?;

    let mut mods = ModMask::from(0u16);
    if spec.ctrl {
        mods |= ModMask::CONTROL;
    }
    if spec.alt {
        mods |= ModMask::M1;
    }
    if spec.shift {
        mods |= ModMask::SHIFT;
    }
    if spec.super_key {
        mods |= ModMask::M4;
    }

    Ok((keycode, mods))
}

fn grab_x11_key_variants(
    conn: &RustConnection,
    root: u32,
    keycode: u8,
    base_mods: ModMask,
) -> std::result::Result<(), String> {
    for extra in [
        ModMask::from(0u16),
        ModMask::M2,
        ModMask::LOCK,
        ModMask::M2 | ModMask::LOCK,
    ] {
        conn.grab_key(
            false,
            root,
            base_mods | extra,
            keycode,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )
        .map_err(|err| format!("X11 grab_key failed: {err}"))?;
    }
    conn.flush()
        .map_err(|err| format!("X11 flush failed: {err}"))?;
    Ok(())
}

fn ungrab_x11_key_variants(conn: &RustConnection, root: u32, keycode: u8, base_mods: ModMask) {
    for extra in [
        ModMask::from(0u16),
        ModMask::M2,
        ModMask::LOCK,
        ModMask::M2 | ModMask::LOCK,
    ] {
        let _ = conn.ungrab_key(keycode, root, base_mods | extra);
    }
    let _ = conn.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_empty_and_populated_gsettings_arrays() {
        assert!(parse_gsettings_string_array("@as []").is_empty());
        assert!(parse_gsettings_string_array("[]").is_empty());
        assert_eq!(
            parse_gsettings_string_array(
                "['/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/']"
            ),
            vec!["/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/"]
        );
    }

    #[test]
    fn merges_secopy_keybinding_without_removing_user_entries() {
        let existing = vec![
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/".to_string(),
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/".to_string(),
        ];
        let merged = merge_custom_keybinding_path(&existing, GNOME_SECOPY_BINDING_PATH);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0], existing[0]);
        assert_eq!(merged[1], existing[1]);
        assert_eq!(merged[2], GNOME_SECOPY_BINDING_PATH);

        // Idempotent when already present.
        let again = merge_custom_keybinding_path(&merged, GNOME_SECOPY_BINDING_PATH);
        assert_eq!(again, merged);

        let formatted = format_gsettings_string_array(&merged);
        assert_eq!(parse_gsettings_string_array(&formatted), merged);
    }

    #[test]
    fn quotes_executable_paths_with_spaces() {
        assert_eq!(
            format_search_command("/home/user/.local/bin/secopy"),
            "/home/user/.local/bin/secopy search"
        );
        assert_eq!(
            format_search_command("/home/my user/bin/secopy"),
            "'/home/my user/bin/secopy' search"
        );
    }
}
