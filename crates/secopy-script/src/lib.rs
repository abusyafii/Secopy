// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rhai::{Array, Dynamic, Engine, Scope, AST};
use secopy_core::ClipboardContent;
use secopy_storage::Storage;
use thiserror::Error;
use tracing::{info, warn};

const MAX_SCRIPT_OPERATIONS: u64 = 50_000;
const MAX_STRING_SIZE: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("script I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("script syntax error: {0}")]
    Syntax(String),

    #[error("script runtime error: {0}")]
    Runtime(String),
}

pub type Result<T> = std::result::Result<T, ScriptError>;

/// Actions collected from on-copy Rhai hook scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookOutcome {
    pub ignore: bool,
    pub replaced_text: Option<String>,
    pub target_tab: Option<String>,
    pub tags: Vec<String>,
    pub pin: bool,
    pub note: Option<String>,
    pub force_sensitive: bool,
    pub ttl_seconds: Option<u64>,
}

struct LoadedScript {
    name: String,
    ast: AST,
}

/// Sandboxed Rhai scripting engine supporting automatic on-copy hooks and CLI `eval`.
pub struct ScriptEngine {
    hooks: Vec<LoadedScript>,
}

impl Default for ScriptEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptEngine {
    #[must_use]
    pub fn new() -> Self {
        Self { hooks: Vec::new() }
    }

    /// Loads and compiles all `*.rhai` scripts from `dir` in alphabetical order.
    #[must_use]
    pub fn load_from_dir(dir: &Path) -> Self {
        let mut engine = Self::new();
        if !dir.exists() {
            return engine;
        }

        let mut paths = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rhai") {
                    paths.push(path);
                }
            }
        }
        paths.sort();

        let compiler = build_sandboxed_engine();
        for path in paths {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("script.rhai")
                .to_string();
            match fs::read_to_string(&path) {
                Ok(source) => match compiler.compile(&source) {
                    Ok(ast) => {
                        info!(script = %name, "loaded Rhai automation hook");
                        engine.hooks.push(LoadedScript { name, ast });
                    }
                    Err(err) => {
                        warn!(script = %name, error = %err, "failed to compile Rhai hook");
                    }
                },
                Err(err) => {
                    warn!(script = %name, error = %err, "failed to read Rhai hook");
                }
            }
        }
        engine
    }

    /// Compiles and appends an in-memory hook script (primarily for tests or dynamic rules).
    pub fn add_hook_source(&mut self, name: impl Into<String>, source: &str) -> Result<()> {
        let compiler = build_sandboxed_engine();
        let ast = compiler
            .compile(source)
            .map_err(|e| ScriptError::Syntax(e.to_string()))?;
        self.hooks.push(LoadedScript {
            name: name.into(),
            ast,
        });
        Ok(())
    }

    #[must_use]
    pub fn loaded_script_names(&self) -> Vec<String> {
        self.hooks.iter().map(|s| s.name.clone()).collect()
    }

    /// Executes all loaded `*.rhai` on-copy hooks against incoming clipboard content.
    #[must_use]
    pub fn run_on_copy_hooks(
        &self,
        text: &str,
        mimes: &[String],
        is_sensitive: bool,
    ) -> HookOutcome {
        if self.hooks.is_empty() {
            return HookOutcome::default();
        }

        let outcome = Arc::new(Mutex::new(HookOutcome::default()));
        let mut engine = build_sandboxed_engine();

        {
            let o = Arc::clone(&outcome);
            engine.register_fn("ignore", move || {
                if let Ok(mut g) = o.lock() {
                    g.ignore = true;
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("pin", move || {
                if let Ok(mut g) = o.lock() {
                    g.pin = true;
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("mark_sensitive", move || {
                if let Ok(mut g) = o.lock() {
                    g.force_sensitive = true;
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("set_ttl", move |seconds: i64| {
                if seconds >= 0 {
                    if let Ok(mut g) = o.lock() {
                        g.ttl_seconds = Some(seconds as u64);
                    }
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("tag", move |t: &str| {
                let cleaned = t.trim().trim_start_matches('#').to_lowercase();
                if !cleaned.is_empty() {
                    if let Ok(mut g) = o.lock() {
                        if !g.tags.contains(&cleaned) {
                            g.tags.push(cleaned);
                        }
                    }
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("move_to_tab", move |tab: &str| {
                let cleaned = tab.trim();
                if !cleaned.is_empty() {
                    if let Ok(mut g) = o.lock() {
                        g.target_tab = Some(cleaned.to_string());
                    }
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("replace_text", move |new_text: &str| {
                if let Ok(mut g) = o.lock() {
                    g.replaced_text = Some(new_text.to_string());
                }
            });
        }
        {
            let o = Arc::clone(&outcome);
            engine.register_fn("set_note", move |note: &str| {
                let cleaned = note.trim();
                if !cleaned.is_empty() {
                    if let Ok(mut g) = o.lock() {
                        g.note = Some(cleaned.to_string());
                    }
                }
            });
        }

        let mime_array: Array = mimes.iter().cloned().map(Dynamic::from).collect();
        for hook in &self.hooks {
            let current_text = outcome
                .lock()
                .ok()
                .and_then(|g| g.replaced_text.clone())
                .unwrap_or_else(|| text.to_string());

            let mut scope = Scope::new();
            scope.push("text", current_text);
            scope.push("mimes", mime_array.clone());
            scope.push("is_sensitive", is_sensitive);

            if let Err(err) = engine.run_ast_with_scope(&mut scope, &hook.ast) {
                warn!(script = %hook.name, error = %err, "Rhai hook execution failed");
            }
            if outcome.lock().is_ok_and(|g| g.ignore) {
                break;
            }
        }

        let final_outcome = outcome.lock().map(|g| g.clone()).unwrap_or_default();
        final_outcome
    }

    /// Evaluates an inline Rhai expression (`secopy eval '<expr>'`) with Secopy storage bindings.
    pub fn eval_expression(
        code: &str,
        storage: &Storage,
        default_tab_id: i64,
        default_max_items: usize,
    ) -> Result<String> {
        let mut engine = build_sandboxed_engine();

        // read(index)
        {
            let st = storage.clone();
            engine.register_fn("read", move |index: i64| -> String {
                if index < 0 {
                    return String::new();
                }
                st.get_item_by_index(default_tab_id, index as usize)
                    .ok()
                    .flatten()
                    .and_then(|item| item.primary_text())
                    .unwrap_or_default()
            });
        }
        // read_tab(tab_name, index)
        {
            let st = storage.clone();
            engine.register_fn("read_tab", move |tab_name: &str, index: i64| -> String {
                if index < 0 {
                    return String::new();
                }
                let Ok(Some(tab)) = st.find_tab_by_name(tab_name) else {
                    return String::new();
                };
                st.get_item_by_index(tab.id, index as usize)
                    .ok()
                    .flatten()
                    .and_then(|item| item.primary_text())
                    .unwrap_or_default()
            });
        }
        // count()
        {
            let st = storage.clone();
            engine.register_fn("count", move || -> i64 {
                st.list_items(default_tab_id, 10_000)
                    .map_or(0, |items| items.len() as i64)
            });
        }
        // tabs()
        {
            let st = storage.clone();
            engine.register_fn("tabs", move || -> Array {
                st.list_tabs()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|t| Dynamic::from(t.name))
                    .collect()
            });
        }
        // add(text)
        {
            let st = storage.clone();
            engine.register_fn("add", move |text: &str| -> bool {
                st.insert_or_bump(default_tab_id, &ClipboardContent::from_text(text))
                    .is_ok()
            });
        }
        // add_to(tab_name, text)
        {
            let st = storage.clone();
            engine.register_fn("add_to", move |tab_name: &str, text: &str| -> bool {
                let tab_id = match st.find_tab_by_name(tab_name) {
                    Ok(Some(t)) => t.id,
                    Ok(None) => match st.create_tab(tab_name, default_max_items) {
                        Ok(t) => t.id,
                        Err(_) => return false,
                    },
                    Err(_) => return false,
                };
                st.insert_or_bump(tab_id, &ClipboardContent::from_text(text))
                    .is_ok()
            });
        }
        // pin(index)
        {
            let st = storage.clone();
            engine.register_fn("pin", move |index: i64| -> bool {
                if index < 0 {
                    return false;
                }
                let Ok(Some(item)) = st.get_item_by_index(default_tab_id, index as usize) else {
                    return false;
                };
                st.set_pinned(item.id, true).is_ok()
            });
        }
        // tag(index, tag_name)
        {
            let st = storage.clone();
            engine.register_fn("tag", move |index: i64, tag_name: &str| -> bool {
                if index < 0 {
                    return false;
                }
                let Ok(Some(item)) = st.get_item_by_index(default_tab_id, index as usize) else {
                    return false;
                };
                st.add_tag(item.id, tag_name).is_ok()
            });
        }
        // note(index, text)
        {
            let st = storage.clone();
            engine.register_fn("note", move |index: i64, note_text: &str| -> bool {
                if index < 0 {
                    return false;
                }
                let Ok(Some(item)) = st.get_item_by_index(default_tab_id, index as usize) else {
                    return false;
                };
                st.set_note(item.id, Some(note_text)).is_ok()
            });
        }

        let value: Dynamic = engine
            .eval(code)
            .map_err(|e| ScriptError::Runtime(e.to_string()))?;

        if value.is_unit() {
            Ok(String::new())
        } else {
            Ok(value.to_string())
        }
    }
}

fn build_sandboxed_engine() -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(MAX_SCRIPT_OPERATIONS);
    engine.set_max_expr_depths(32, 32);
    engine.set_max_string_size(MAX_STRING_SIZE);
    engine.set_max_array_size(4096);
    engine
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn on_copy_hooks_tag_route_transform_and_ignore() {
        let mut engine = ScriptEngine::new();
        engine
            .add_hook_source(
                "01-links.rhai",
                r#"
                if text.starts_with("https://github.com/") {
                    tag("github");
                    move_to_tab("Links");
                    pin();
                    set_note("GitHub URL");
                }
                if text.contains("DROP_ME") {
                    ignore();
                }
                "#,
            )
            .unwrap();

        let gh = engine.run_on_copy_hooks(
            "https://github.com/abusyafii/CPMax",
            &["text/plain".to_string()],
            false,
        );
        assert!(!gh.ignore);
        assert_eq!(gh.tags, vec!["github"]);
        assert_eq!(gh.target_tab.as_deref(), Some("Links"));
        assert!(gh.pin);
        assert_eq!(gh.note.as_deref(), Some("GitHub URL"));

        let ignored =
            engine.run_on_copy_hooks("secret DROP_ME payload", &["text/plain".to_string()], false);
        assert!(ignored.ignore);
    }

    #[test]
    fn sandbox_stops_infinite_loops_safely() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 50).unwrap();
        let tab = store.default_tab().unwrap();

        let err = ScriptEngine::eval_expression("loop {}", &store, tab.id, 50).unwrap_err();
        assert!(matches!(err, ScriptError::Runtime(_)));
    }

    #[test]
    fn eval_reads_and_mutates_clipboard_history() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 50).unwrap();
        let tab = store.default_tab().unwrap();
        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("hello secopy"))
            .unwrap();

        let upper =
            ScriptEngine::eval_expression("read(0).to_upper()", &store, tab.id, 50).unwrap();
        assert_eq!(upper, "HELLO SECOPY");

        let added = ScriptEngine::eval_expression(
            r#"add("from rhai"); pin(0); tag(0, "scripted"); count()"#,
            &store,
            tab.id,
            50,
        )
        .unwrap();
        assert_eq!(added, "2");

        let top = store.get_item_by_index(tab.id, 0).unwrap().unwrap();
        assert_eq!(top.primary_text().as_deref(), Some("from rhai"));
        assert!(top.is_pinned);
        assert_eq!(top.tags, vec!["scripted"]);
    }
}
