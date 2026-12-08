use crate::{
    db::ShelfStore,
    panel::LABEL,
    today::{parse_day, today_add, today_schedule, ScheduleRequest},
};
use chrono::{Local, NaiveDate, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use std::ffi::c_void;
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};
#[cfg(target_os = "macos")]
use tokio::sync::oneshot;

const PREFS: &str = "obsidian";
const CHANGED: &str = "obsidian:changed";
const DEFAULT_MEMORY_NOTE_PATH: &str = "Janus/Memory.md";
const LEGACY_MEMORY_NOTE_PATH: &str = "Edge Rail/Memory.md";
const MAX_INDEX_NOTES: usize = 5000;
const MAX_NOTE_CONTEXT_BYTES: usize = 64 * 1024;
const MAX_MEMORY_CONTEXT_BYTES: usize = 4 * 1024;
const MAX_DIFF_LINES: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ObsidianSettings {
    pub vault_path: String,
    pub daily_note_pattern: String,
    pub auto_create_daily: bool,
    pub memory_note_path: String,
    pub auto_save_memory: bool,
}

impl Default for ObsidianSettings {
    fn default() -> Self {
        Self {
            vault_path: String::new(),
            daily_note_pattern: "{{YYYY-MM-DD}}.md".into(),
            auto_create_daily: true,
            memory_note_path: DEFAULT_MEMORY_NOTE_PATH.into(),
            auto_save_memory: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsidianNoteMeta {
    pub rel_path: String,
    pub title: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ObsidianEditOp {
    AppendEnd { content: String },
    AppendUnderHeading { heading: String, content: String },
    ReplaceExact { search: String, replace: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ObsidianEditPlan {
    pub target_path: String,
    #[serde(default)]
    pub summary: String,
    pub operations: Vec<ObsidianEditOp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsidianEditPreview {
    pub target_path: String,
    pub summary: String,
    pub operation_labels: Vec<String>,
    pub diff: Vec<DiffLine>,
    pub added_lines: usize,
    pub removed_lines: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RailCalendarEventAction {
    pub title: String,
    #[serde(default)]
    pub date: String,
    pub start_time: String,
    #[serde(default = "default_duration_mins")]
    pub duration_mins: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RailReminderAction {
    pub title: String,
    #[serde(default = "default_duration_mins")]
    pub duration_mins: u16,
    #[serde(default)]
    pub due_date: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RailObsidianTaskAction {
    pub content: String,
    #[serde(default)]
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RailMemoryUpdateAction {
    #[serde(default)]
    pub heading: String,
    pub content: String,
}

fn default_duration_mins() -> u16 {
    30
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RailActionsPlan {
    pub calendar_events: Vec<RailCalendarEventAction>,
    pub reminders: Vec<RailReminderAction>,
    pub obsidian_tasks: Vec<RailObsidianTaskAction>,
    pub memory_updates: Vec<RailMemoryUpdateAction>,
}

impl RailActionsPlan {
    pub fn is_empty(&self) -> bool {
        self.calendar_events.is_empty()
            && self.reminders.is_empty()
            && self.obsidian_tasks.is_empty()
            && self.memory_updates.is_empty()
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RailActionsResult {
    pub applied_count: usize,
    pub summaries: Vec<String>,
    pub touched_obsidian: bool,
    pub touched_today: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedObsidianResponse {
    pub clean_text: String,
    pub plan: Option<ObsidianEditPlan>,
    pub preview: Option<ObsidianEditPreview>,
    pub parse_error: Option<String>,
    pub actions: Option<RailActionsPlan>,
    pub actions_error: Option<String>,
    pub auto_save_memory: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyAppendResult {
    pub rel_path: String,
    pub created: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct UndoEntry {
    rel_path: String,
    original_bytes: Option<Vec<u8>>,
}

pub struct ObsidianManager {
    undo_dir: PathBuf,
    last_undo: Mutex<Option<UndoEntry>>,
}

impl ObsidianManager {
    pub fn new(app_data: PathBuf) -> Self {
        Self {
            undo_dir: app_data.join("obsidian_undo"),
            last_undo: Mutex::new(None),
        }
    }

    fn save_undo(&self, entry: UndoEntry) -> Result<(), String> {
        fs::create_dir_all(&self.undo_dir)
            .map_err(|e| format!("Failed to create undo backup directory: {e}"))?;
        let backup = serde_json::to_vec(&entry)
            .map_err(|e| format!("Failed to serialize undo backup: {e}"))?;
        atomic_write(&self.undo_dir.join("last_backup.json"), &backup)?;
        let mut guard = self
            .last_undo
            .lock()
            .map_err(|_| "Obsidian undo state is unavailable".to_owned())?;
        *guard = Some(entry);
        Ok(())
    }

    fn take_undo(&self) -> Result<UndoEntry, String> {
        let mut guard = self
            .last_undo
            .lock()
            .map_err(|_| "Obsidian undo state is unavailable".to_owned())?;
        if let Some(entry) = guard.take() {
            let _ = fs::remove_file(self.undo_dir.join("last_backup.json"));
            return Ok(entry);
        }
        let disk_path = self.undo_dir.join("last_backup.json");
        if disk_path.exists() {
            let bytes =
                fs::read(&disk_path).map_err(|e| format!("Failed to read undo backup: {e}"))?;
            let entry: UndoEntry = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Undo backup is corrupted: {e}"))?;
            let _ = fs::remove_file(&disk_path);
            return Ok(entry);
        }
        Err("Nothing to undo.".into())
    }
}

fn load_settings(app: &AppHandle) -> Result<ObsidianSettings, String> {
    app.state::<ShelfStore>().setting(PREFS)
}

fn canonical_vault(settings: &ObsidianSettings) -> Result<PathBuf, String> {
    let raw = settings.vault_path.trim();
    if raw.is_empty() {
        return Err("Select an Obsidian vault in Settings → Integrations first.".into());
    }
    let path = PathBuf::from(raw);
    let canonical = path
        .canonicalize()
        .map_err(|_| "Configured Obsidian vault folder could not be accessed.".to_owned())?;
    if !canonical.is_dir() {
        return Err("Configured Obsidian vault path is not a folder.".into());
    }
    Ok(canonical)
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

pub(crate) fn validate_rel_path(rel_path: &str) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Note path is empty or invalid.".into());
    }
    if trimmed.starts_with('/') {
        return Err("Note path must be relative to the Obsidian vault.".into());
    }
    let rel = PathBuf::from(&trimmed);
    let mut normalized = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.starts_with('.') {
                    return Err("Hidden folders and files cannot be targeted.".into());
                }
                normalized.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Path traversal outside the Obsidian vault is not allowed.".into());
            }
        }
    }
    if normalized.as_os_str().is_empty() || !is_markdown_path(&normalized) {
        return Err("Target note must be a .md file inside the Obsidian vault.".into());
    }
    Ok(normalized)
}

fn resolve_existing_note(vault: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let rel = validate_rel_path(rel_path)?;
    let joined = vault.join(&rel);
    let canonical = joined
        .canonicalize()
        .map_err(|_| format!("Note \"{}\" was not found in the vault.", rel.display()))?;
    if !canonical.starts_with(vault) {
        return Err("Note resolves outside the Obsidian vault.".into());
    }
    if !canonical.is_file() {
        return Err(format!("\"{}\" is not a file.", rel.display()));
    }
    Ok(canonical)
}

fn ensure_path_within_vault(vault: &Path, candidate: &Path) -> Result<(), String> {
    if candidate.exists() {
        let canonical = candidate
            .canonicalize()
            .map_err(|e| format!("Failed to resolve target note path: {e}"))?;
        if !canonical.starts_with(vault) {
            return Err("Target note resolves outside the Obsidian vault.".into());
        }
        return Ok(());
    }
    let mut ancestor = candidate.parent();
    while let Some(dir) = ancestor {
        if dir.exists() {
            let canonical = dir
                .canonicalize()
                .map_err(|e| format!("Failed to resolve target folder: {e}"))?;
            if !canonical.starts_with(vault) {
                return Err("Target folder resolves outside the Obsidian vault.".into());
            }
            return Ok(());
        }
        ancestor = dir.parent();
    }
    Err("Target path is outside the Obsidian vault.".into())
}

pub(crate) fn resolve_daily_note_path(
    vault: &Path,
    pattern: &str,
    date: NaiveDate,
) -> Result<(String, PathBuf), String> {
    let raw_pattern = if pattern.trim().is_empty() {
        "{{YYYY-MM-DD}}.md"
    } else {
        pattern.trim()
    };
    let expanded = raw_pattern
        .replace("{{YYYY-MM-DD}}", &date.format("%Y-%m-%d").to_string())
        .replace("{{YYYY}}", &date.format("%Y").to_string())
        .replace("{{MM}}", &date.format("%m").to_string())
        .replace("{{DD}}", &date.format("%d").to_string());
    let with_ext = if expanded.to_ascii_lowercase().ends_with(".md") {
        expanded
    } else {
        format!("{expanded}.md")
    };
    let rel = validate_rel_path(&with_ext)?;
    let full = vault.join(&rel);
    ensure_path_within_vault(vault, &full)?;
    Ok((rel.to_string_lossy().replace('\\', "/"), full))
}

fn scan_vault(vault: &Path) -> Vec<ObsidianNoteMeta> {
    let mut notes = Vec::new();
    let mut stack = vec![vault.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() || !is_markdown_path(&path) {
                continue;
            }
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            let Ok(rel) = canonical.strip_prefix(vault) else {
                continue;
            };
            let rel_path = rel.to_string_lossy().replace('\\', "/");
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| rel_path.clone());
            let updated_at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            notes.push(ObsidianNoteMeta {
                rel_path,
                title,
                updated_at,
            });
            if notes.len() >= MAX_INDEX_NOTES {
                break;
            }
        }
        if notes.len() >= MAX_INDEX_NOTES {
            break;
        }
    }
    notes.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    notes
}

fn resolve_abs_path_in_vault(vault: &Path, abs_path: &str) -> Option<ObsidianNoteMeta> {
    let path = PathBuf::from(abs_path);
    if !is_markdown_path(&path) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    if !canonical.is_file() {
        return None;
    }
    let rel = canonical.strip_prefix(vault).ok()?;
    if rel.components().any(|c| match c {
        Component::Normal(part) => part.to_string_lossy().starts_with('.'),
        _ => true,
    }) {
        return None;
    }
    let rel_path = rel.to_string_lossy().replace('\\', "/");
    let title = canonical
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_path.clone());
    let updated_at = fs::metadata(&canonical)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Some(ObsidianNoteMeta {
        rel_path,
        title,
        updated_at,
    })
}

pub(crate) fn strip_thinking(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let lower = raw.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < raw.len() {
        if let Some(rel_start) = lower[cursor..].find("<think>") {
            let abs_start = cursor + rel_start;
            out.push_str(&raw[cursor..abs_start]);
            let after_open = abs_start + "<think>".len();
            if let Some(rel_end) = lower[after_open..].find("</think>") {
                cursor = after_open + rel_end + "</think>".len();
            } else {
                // Unclosed trailing <think> block (e.g. truncated generation).
                break;
            }
        } else {
            out.push_str(&raw[cursor..]);
            break;
        }
    }
    out.trim().to_owned()
}

fn scan_fenced_blocks(clean: &str, langs: &[&str]) -> Vec<(usize, usize, String, String)> {
    let mut lines_iter = clean.split_inclusive('\n').peekable();
    let mut offset = 0usize;
    let mut blocks = Vec::new();
    while let Some(line) = lines_iter.next() {
        let start = offset;
        offset += line.len();
        let trimmed = line.trim();
        if let Some(lang) = trimmed.strip_prefix("```") {
            let lang = lang.trim().to_ascii_lowercase();
            let mut body = String::new();
            let mut end = offset;
            let mut closed = false;
            for inner in lines_iter.by_ref() {
                end += inner.len();
                if inner.trim() == "```" {
                    closed = true;
                    break;
                }
                body.push_str(inner);
            }
            offset = end;
            if closed && langs.iter().any(|allowed| *allowed == lang) {
                blocks.push((start, end, lang, body));
            }
        }
    }
    blocks
}

fn strip_fenced_span(clean: &str, start: usize, end: usize) -> String {
    let mut without = String::with_capacity(clean.len());
    without.push_str(clean[..start].trim_end());
    let rest = clean[end..].trim_start();
    if !without.is_empty() && !rest.is_empty() {
        without.push_str("\n\n");
    }
    without.push_str(rest);
    without.trim().to_owned()
}

fn extract_edit_block(clean: &str) -> Option<(String, String)> {
    let blocks = scan_fenced_blocks(clean, &["obsidian-edit", "json"]);
    let chosen = blocks
        .iter()
        .rfind(|(_, _, lang, _)| lang == "obsidian-edit")
        .or_else(|| {
            blocks.iter().rfind(|(_, _, _, body)| {
                body.contains("\"target_path\"") && body.contains("\"operations\"")
            })
        })?;
    let (start, end, _, body) = chosen;
    Some((body.trim().to_owned(), strip_fenced_span(clean, *start, *end)))
}

fn extract_rail_actions_block(clean: &str) -> Option<(String, String)> {
    let blocks = scan_fenced_blocks(clean, &["rail-actions", "json"]);
    let chosen = blocks
        .iter()
        .rfind(|(_, _, lang, _)| lang == "rail-actions")
        .or_else(|| {
            blocks.iter().rfind(|(_, _, _, body)| {
                body.contains("\"calendar_events\"")
                    || body.contains("\"reminders\"")
                    || body.contains("\"obsidian_tasks\"")
                    || body.contains("\"memory_updates\"")
            })
        })?;
    let (start, end, _, body) = chosen;
    Some((body.trim().to_owned(), strip_fenced_span(clean, *start, *end)))
}

fn detect_newline(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn split_lines_preserve(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

fn heading_level(trimmed_line: &str) -> Option<usize> {
    let hashes = trimmed_line.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed_line[hashes..];
    if rest.starts_with(' ') || rest.starts_with('\t') {
        Some(hashes)
    } else {
        None
    }
}

fn is_fence_toggle(trimmed: &str) -> Option<char> {
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn apply_append_end(text: &str, content: &str) -> Result<String, String> {
    let addition = normalize_newlines(content).trim_matches('\n').to_owned();
    if addition.is_empty() {
        return Err("append_end operation has empty content.".into());
    }
    let mut out = text.to_owned();
    if out.is_empty() {
        out.push_str(&addition);
        out.push('\n');
        return Ok(out);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&addition);
    out.push('\n');
    Ok(out)
}

fn apply_append_under_heading(text: &str, heading: &str, content: &str) -> Result<String, String> {
    let target_heading = heading.trim();
    let target_level = heading_level(target_heading).ok_or_else(|| {
        format!("Heading \"{target_heading}\" must start with Markdown '#' markers.")
    })?;
    let addition = normalize_newlines(content).trim_matches('\n').to_owned();
    if addition.is_empty() {
        return Err("append_under_heading operation has empty content.".into());
    }

    let had_trailing_nl = text.ends_with('\n');
    let body = if had_trailing_nl {
        &text[..text.len() - 1]
    } else {
        text
    };
    let mut lines: Vec<String> = split_lines_preserve(body)
        .into_iter()
        .map(str::to_owned)
        .collect();

    let mut idx = 0usize;
    // Skip top YAML frontmatter (`--- ... ---`) so horizontal rules or comments inside it are never matched.
    if lines.first().is_some_and(|l| l.trim() == "---") {
        idx = 1;
        while idx < lines.len() {
            let trimmed = lines[idx].trim();
            idx += 1;
            if trimmed == "---" || trimmed == "..." {
                break;
            }
        }
    }

    let mut in_fence: Option<char> = None;
    let mut matches = Vec::new();
    for (i, line) in lines.iter().enumerate().skip(idx) {
        let trimmed = line.trim();
        if let Some(fence_ch) = is_fence_toggle(trimmed) {
            match in_fence {
                Some(open) if open == fence_ch => in_fence = None,
                None => in_fence = Some(fence_ch),
                _ => {}
            }
            continue;
        }
        if in_fence.is_some() {
            continue;
        }
        if trimmed == target_heading {
            matches.push(i);
        }
    }

    if matches.is_empty() {
        return Err(format!(
            "Heading \"{target_heading}\" was not found in the note."
        ));
    }
    if matches.len() > 1 {
        return Err(format!(
            "Heading \"{target_heading}\" appears {} times; cannot target uniquely.",
            matches.len()
        ));
    }

    let start = matches[0];
    let mut section_end = lines.len();
    let mut scan_fence: Option<char> = None;
    for (i, line) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = line.trim();
        if let Some(fence_ch) = is_fence_toggle(trimmed) {
            match scan_fence {
                Some(open) if open == fence_ch => scan_fence = None,
                None => scan_fence = Some(fence_ch),
                _ => {}
            }
            continue;
        }
        if scan_fence.is_some() {
            continue;
        }
        if let Some(level) = heading_level(trimmed) {
            if level <= target_level {
                section_end = i;
                break;
            }
        }
    }

    // Insert before trailing blank lines inside the section, keeping blank spacing before next heading.
    let mut insert_at = section_end;
    while insert_at > start + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }

    let new_lines: Vec<String> = addition.split('\n').map(str::to_owned).collect();
    lines.splice(insert_at..insert_at, new_lines);

    let mut result = lines.join("\n");
    if had_trailing_nl || !result.ends_with('\n') {
        result.push('\n');
    }
    Ok(result)
}

fn apply_replace_exact(text: &str, search: &str, replace: &str) -> Result<String, String> {
    let search_norm = normalize_newlines(search);
    if search_norm.trim().is_empty() {
        return Err("replace_exact search text cannot be empty.".into());
    }
    let replace_norm = normalize_newlines(replace);
    let count = text.matches(&search_norm).count();
    if count == 0 {
        let snippet: String = search_norm.lines().next().unwrap_or("").chars().take(60).collect();
        return Err(format!(
            "Exact search text was not found (starts with: \"{snippet}\")."
        ));
    }
    if count > 1 {
        return Err(format!(
            "Exact search text matched {count} times; provide more surrounding context so it matches uniquely."
        ));
    }
    Ok(text.replacen(&search_norm, &replace_norm, 1))
}

pub(crate) fn apply_operations(
    original: &str,
    _target_path: &str,
    ops: &[ObsidianEditOp],
) -> Result<String, String> {
    if ops.is_empty() {
        return Err("Edit plan contains no operations.".into());
    }
    let eol = detect_newline(original);
    let mut current = normalize_newlines(original);
    for op in ops {
        current = match op {
            ObsidianEditOp::AppendEnd { content } => apply_append_end(&current, content)?,
            ObsidianEditOp::AppendUnderHeading { heading, content } => {
                apply_append_under_heading(&current, heading, content)?
            }
            ObsidianEditOp::ReplaceExact { search, replace } => {
                apply_replace_exact(&current, search, replace)?
            }
        };
    }
    if eol == "\r\n" {
        Ok(current.replace('\n', "\r\n"))
    } else {
        Ok(current)
    }
}

fn op_labels(ops: &[ObsidianEditOp]) -> Vec<String> {
    let mut labels = Vec::new();
    for op in ops {
        let label = match op {
            ObsidianEditOp::AppendEnd { .. } => "+ Append".to_owned(),
            ObsidianEditOp::AppendUnderHeading { heading, .. } => format!("+ Under {heading}"),
            ObsidianEditOp::ReplaceExact { .. } => "~ Replace".to_owned(),
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels
}

fn compute_diff(original: &str, updated: &str) -> (Vec<DiffLine>, usize, usize) {
    let a_norm = normalize_newlines(original);
    let b_norm = normalize_newlines(updated);
    let a: Vec<&str> = split_lines_preserve(a_norm.strip_suffix('\n').unwrap_or(&a_norm));
    let b: Vec<&str> = split_lines_preserve(b_norm.strip_suffix('\n').unwrap_or(&b_norm));

    // Trim common prefix and suffix to keep LCS table tiny even for large notes.
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut raw_ops: Vec<(&'static str, &str)> = Vec::new();
    for line in &a[..prefix] {
        raw_ops.push(("context", line));
    }

    if a_mid.len() * b_mid.len() <= 200_000 {
        let n = a_mid.len();
        let m = b_mid.len();
        let mut dp = vec![0usize; (n + 1) * (m + 1)];
        let stride = m + 1;
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * stride + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * stride + (j + 1)] + 1
                } else {
                    dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                raw_ops.push(("context", a_mid[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
                raw_ops.push(("remove", a_mid[i]));
                i += 1;
            } else {
                raw_ops.push(("add", b_mid[j]));
                j += 1;
            }
        }
        while i < n {
            raw_ops.push(("remove", a_mid[i]));
            i += 1;
        }
        while j < m {
            raw_ops.push(("add", b_mid[j]));
            j += 1;
        }
    } else {
        for line in a_mid {
            raw_ops.push(("remove", line));
        }
        for line in b_mid {
            raw_ops.push(("add", line));
        }
    }

    for line in &a[a.len() - suffix..] {
        raw_ops.push(("context", line));
    }

    let mut keep = vec![false; raw_ops.len()];
    for (idx, (kind, _)) in raw_ops.iter().enumerate() {
        if *kind != "context" {
            let lo = idx.saturating_sub(2);
            let hi = (idx + 3).min(raw_ops.len());
            for flag in &mut keep[lo..hi] {
                *flag = true;
            }
        }
    }

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut diff = Vec::new();
    let mut in_gap = false;
    for (idx, (kind, text)) in raw_ops.iter().enumerate() {
        if *kind == "add" {
            added += 1;
        } else if *kind == "remove" {
            removed += 1;
        }
        if keep[idx] {
            if in_gap && !diff.is_empty() {
                diff.push(DiffLine {
                    kind: "context",
                    text: "…".into(),
                });
            }
            in_gap = false;
            if diff.len() < MAX_DIFF_LINES {
                diff.push(DiffLine {
                    kind,
                    text: (*text).to_owned(),
                });
            }
        } else {
            in_gap = true;
        }
    }
    (diff, added, removed)
}

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "Target note has no parent directory.".to_owned())?;
    if !parent.exists() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create parent folder: {e}"))?;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp = parent.join(format!(".janus-tmp-{}-{stamp}.md", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(format!("Failed writing temporary file: {err}"));
    }
    if let Err(err) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(format!("Failed replacing note atomically: {err}"));
    }
    Ok(())
}

pub(crate) fn read_note_for_context(app: &AppHandle, rel_path: &str) -> Result<String, String> {
    let settings = load_settings(app)?;
    let vault = canonical_vault(&settings)?;
    let path = resolve_existing_note(&vault, rel_path)?;
    let bytes = fs::read(&path).map_err(|e| format!("Could not read note \"{rel_path}\": {e}"))?;
    if bytes.len() > MAX_NOTE_CONTEXT_BYTES {
        let text = String::from_utf8_lossy(&bytes[..MAX_NOTE_CONTEXT_BYTES]);
        return Ok(format!(
            "{text}\n\n[Truncated at 64 KB for prompt context]"
        ));
    }
    String::from_utf8(bytes)
        .map_err(|_| format!("Note \"{rel_path}\" is not valid UTF-8 Markdown."))
}

pub(crate) fn today_daily_context(app: &AppHandle) -> Option<(String, String)> {
    let settings = load_settings(app).ok()?;
    let vault = canonical_vault(&settings).ok()?;
    let (rel_path, full) =
        resolve_daily_note_path(&vault, &settings.daily_note_pattern, Local::now().date_naive())
            .ok()?;
    let content = if full.exists() {
        fs::read_to_string(&full).unwrap_or_default()
    } else {
        String::new()
    };
    Some((rel_path, content))
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub(crate) fn resolve_memory_note_path(vault: &Path, raw: &str) -> Result<(String, PathBuf), String> {
    let path_str = if raw.trim().is_empty() {
        DEFAULT_MEMORY_NOTE_PATH
    } else {
        raw.trim()
    };
    let with_ext = if path_str.to_ascii_lowercase().ends_with(".md") {
        path_str.to_owned()
    } else {
        format!("{path_str}.md")
    };
    let rel = validate_rel_path(&with_ext)?;
    let full = vault.join(&rel);
    ensure_path_within_vault(vault, &full)?;
    Ok((rel.to_string_lossy().replace('\\', "/"), full))
}

fn initial_memory_note(date: NaiveDate) -> String {
    format!(
        "---\nupdated: {}\n---\n\n## Preferences & Workflow\n\n## Active Projects & Context\n\n## Notes & Facts\n",
        date.format("%Y-%m-%d")
    )
}

fn update_frontmatter_updated(text: &str, date: NaiveDate) -> String {
    let eol = detect_newline(text);
    let norm = normalize_newlines(text);
    let mut lines: Vec<String> = split_lines_preserve(norm.strip_suffix('\n').unwrap_or(&norm))
        .into_iter()
        .map(str::to_owned)
        .collect();
    if lines.first().is_some_and(|l| l.trim() == "---") {
        let mut closing = None;
        let mut updated_line = None;
        for (i, line) in lines.iter().enumerate().skip(1) {
            let trimmed = line.trim();
            if trimmed == "---" || trimmed == "..." {
                closing = Some(i);
                break;
            }
            if trimmed.starts_with("updated:") {
                updated_line = Some(i);
            }
        }
        if let Some(end_idx) = closing {
            let stamp = format!("updated: {}", date.format("%Y-%m-%d"));
            if let Some(idx) = updated_line {
                lines[idx] = stamp;
            } else {
                lines.insert(end_idx, stamp);
            }
            let mut out = lines.join("\n");
            if norm.ends_with('\n') || !out.ends_with('\n') {
                out.push('\n');
            }
            return if eol == "\r\n" {
                out.replace('\n', "\r\n")
            } else {
                out
            };
        }
    }
    text.to_owned()
}

fn read_memory_note_in_vault(vault: &Path, configured_path: &str) -> Option<(String, String)> {
    let (rel_path, full) = resolve_memory_note_path(vault, configured_path).ok()?;
    let (resolved_rel, target) = if full.is_file() {
        (rel_path, full)
    } else if rel_path == DEFAULT_MEMORY_NOTE_PATH {
        let (legacy_rel, legacy_full) =
            resolve_memory_note_path(vault, LEGACY_MEMORY_NOTE_PATH).ok()?;
        if !legacy_full.is_file() {
            return None;
        }
        (legacy_rel, legacy_full)
    } else {
        return None;
    };
    let content = fs::read_to_string(&target).ok()?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some((resolved_rel, truncate_utf8(trimmed, MAX_MEMORY_CONTEXT_BYTES)))
}

pub(crate) fn read_memory_note_for_context(app: &AppHandle) -> Option<(String, String)> {
    let settings = load_settings(app).ok()?;
    let vault = canonical_vault(&settings).ok()?;
    read_memory_note_in_vault(&vault, &settings.memory_note_path)
}

fn apply_memory_updates_in_vault(
    vault: &Path,
    manager: &ObsidianManager,
    settings: &ObsidianSettings,
    updates: &[RailMemoryUpdateAction],
) -> Result<String, String> {
    if updates.is_empty() {
        return Err("No memory updates provided.".into());
    }
    let today = Local::now().date_naive();
    let (rel_path, target) = resolve_memory_note_path(vault, &settings.memory_note_path)?;
    let existed = target.is_file();
    let original_bytes = if existed {
        Some(
            fs::read(&target)
                .map_err(|e| format!("Could not read Memory Note \"{rel_path}\": {e}"))?,
        )
    } else {
        None
    };
    let mut current = if let Some(ref bytes) = original_bytes {
        String::from_utf8(bytes.clone())
            .map_err(|_| format!("Memory Note \"{rel_path}\" is not valid UTF-8 Markdown."))?
    } else {
        initial_memory_note(today)
    };

    for item in updates {
        let content = item.content.trim();
        if content.is_empty() {
            continue;
        }
        let heading = if item.heading.trim().is_empty() {
            "## Notes & Facts"
        } else {
            item.heading.trim()
        };
        current = match apply_append_under_heading(&current, heading, content) {
            Ok(updated) => updated,
            Err(_) => {
                let section = format!("{heading}\n{content}");
                apply_append_end(&current, &section)?
            }
        };
    }
    current = update_frontmatter_updated(&current, today);
    manager.save_undo(UndoEntry {
        rel_path: rel_path.clone(),
        original_bytes,
    })?;
    atomic_write(&target, current.as_bytes())?;
    Ok(rel_path)
}

fn build_preview(vault: &Path, plan: &ObsidianEditPlan) -> Result<(PathBuf, String, String, ObsidianEditPreview), String> {
    let target = resolve_existing_note(vault, &plan.target_path)?;
    let original = fs::read_to_string(&target)
        .map_err(|e| format!("Could not read \"{}\" as UTF-8: {e}", plan.target_path))?;
    let updated = apply_operations(&original, &plan.target_path, &plan.operations)?;
    let (diff, added_lines, removed_lines) = compute_diff(&original, &updated);
    let preview = ObsidianEditPreview {
        target_path: plan.target_path.clone(),
        summary: plan.summary.clone(),
        operation_labels: op_labels(&plan.operations),
        diff,
        added_lines,
        removed_lines,
    };
    Ok((target, original, updated, preview))
}

#[tauri::command]
pub fn obsidian_settings(app: AppHandle) -> Result<ObsidianSettings, String> {
    load_settings(&app)
}

#[tauri::command]
pub fn obsidian_save_settings(
    app: AppHandle,
    mut settings: ObsidianSettings,
) -> Result<ObsidianSettings, String> {
    settings.vault_path = settings.vault_path.trim().to_owned();
    if !settings.vault_path.is_empty() {
        let canonical = canonical_vault(&settings)?;
        settings.vault_path = canonical.to_string_lossy().into_owned();
    }
    let pattern = settings.daily_note_pattern.trim();
    settings.daily_note_pattern = if pattern.is_empty() {
        "{{YYYY-MM-DD}}.md".into()
    } else {
        pattern.to_owned()
    };
    let mem_path = settings.memory_note_path.trim();
    settings.memory_note_path = if mem_path.is_empty() {
        DEFAULT_MEMORY_NOTE_PATH.into()
    } else {
        mem_path.to_owned()
    };
    if !settings.vault_path.is_empty() {
        let vault = PathBuf::from(&settings.vault_path);
        resolve_daily_note_path(
            &vault,
            &settings.daily_note_pattern,
            Local::now().date_naive(),
        )?;
        resolve_memory_note_path(&vault, &settings.memory_note_path)?;
    }
    app.state::<ShelfStore>().save_setting(PREFS, &settings)?;
    let _ = app.emit_to(LABEL, CHANGED, &settings);
    Ok(settings)
}

#[cfg(target_os = "macos")]
type VaultReply = oneshot::Sender<Option<PathBuf>>;
#[cfg(target_os = "macos")]
extern "C" {
    fn rail_choose_obsidian_vault(
        context: *mut c_void,
        complete: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    );
}

#[tauri::command]
pub async fn obsidian_choose_vault(app: AppHandle) -> Result<ObsidianSettings, String> {
    #[cfg(target_os = "macos")]
    let chosen = {
        unsafe extern "C" fn complete(context: *mut c_void, bytes: *const u8, size: usize) {
            let reply = unsafe { Box::from_raw(context.cast::<VaultReply>()) };
            let paths: Vec<PathBuf> = if size == 0 {
                Vec::new()
            } else {
                serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, size) })
                    .unwrap_or_default()
            };
            let _ = reply.send(paths.into_iter().next());
        }
        let (tx, rx) = oneshot::channel::<Option<PathBuf>>();
        app.run_on_main_thread(move || unsafe {
            let context = Box::into_raw(Box::new(tx)).cast::<c_void>();
            rail_choose_obsidian_vault(context, complete);
        })
        .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "Obsidian vault picker closed unexpectedly".to_owned())?
    };
    #[cfg(target_os = "windows")]
    let chosen = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Select Obsidian Vault")
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let mut current = load_settings(&app)?;
    if let Some(path) = chosen {
        #[cfg(target_os = "windows")]
        {
            current.vault_path = crate::windows_platform::strip_unc_prefix(&path);
        }
        #[cfg(not(target_os = "windows"))]
        {
            current.vault_path = path.to_string_lossy().into_owned();
        }
        return obsidian_save_settings(app, current);
    }
    Ok(current)
}

#[tauri::command]
pub fn obsidian_list_notes(app: AppHandle) -> Result<Vec<ObsidianNoteMeta>, String> {
    let settings = load_settings(&app)?;
    if settings.vault_path.trim().is_empty() {
        return Ok(Vec::new());
    }
    let vault = canonical_vault(&settings)?;
    Ok(scan_vault(&vault))
}

#[tauri::command]
pub fn read_obsidian_note(app: AppHandle, rel_path: String) -> Result<String, String> {
    let settings = load_settings(&app)?;
    let vault = canonical_vault(&settings)?;
    let path = resolve_existing_note(&vault, &rel_path)?;
    fs::read_to_string(&path).map_err(|e| format!("Could not read note \"{rel_path}\": {e}"))
}

#[tauri::command]
pub fn obsidian_resolve_path(
    app: AppHandle,
    path: String,
) -> Result<Option<ObsidianNoteMeta>, String> {
    let settings = load_settings(&app)?;
    if settings.vault_path.trim().is_empty() {
        return Ok(None);
    }
    let vault = canonical_vault(&settings)?;
    Ok(resolve_abs_path_in_vault(&vault, &path))
}

#[tauri::command]
pub fn obsidian_parse_response(
    app: AppHandle,
    response: String,
) -> Result<ParsedObsidianResponse, String> {
    let auto_save_memory = load_settings(&app).is_ok_and(|s| s.auto_save_memory);
    let clean = strip_thinking(&response);

    let (actions, actions_error, after_actions) =
        if let Some((actions_json, stripped)) = extract_rail_actions_block(&clean) {
            match serde_json::from_str::<RailActionsPlan>(&actions_json) {
                Ok(parsed) if parsed.is_empty() => (None, None, stripped),
                Ok(parsed) => (Some(parsed), None, stripped),
                Err(err) => (
                    None,
                    Some(format!("Invalid rail-actions JSON: {err}")),
                    stripped,
                ),
            }
        } else {
            (None, None, clean)
        };

    let Some((json_body, clean_text)) = extract_edit_block(&after_actions) else {
        return Ok(ParsedObsidianResponse {
            clean_text: after_actions,
            plan: None,
            preview: None,
            parse_error: None,
            actions,
            actions_error,
            auto_save_memory,
        });
    };
    let plan: ObsidianEditPlan = match serde_json::from_str(&json_body) {
        Ok(plan) => plan,
        Err(err) => {
            return Ok(ParsedObsidianResponse {
                clean_text,
                plan: None,
                preview: None,
                parse_error: Some(format!("Invalid obsidian-edit JSON: {err}")),
                actions,
                actions_error,
                auto_save_memory,
            });
        }
    };
    match preview_obsidian_edit(app, plan.clone()) {
        Ok(preview) => Ok(ParsedObsidianResponse {
            clean_text,
            plan: Some(plan),
            preview: Some(preview),
            parse_error: None,
            actions,
            actions_error,
            auto_save_memory,
        }),
        Err(err) => Ok(ParsedObsidianResponse {
            clean_text,
            plan: Some(plan),
            preview: None,
            parse_error: Some(err),
            actions,
            actions_error,
            auto_save_memory,
        }),
    }
}

fn parse_hh_mm(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    let time = NaiveTime::parse_from_str(trimmed, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(trimmed, "%H:%M:%S"))
        .map_err(|_| format!("Invalid start_time \"{trimmed}\" (expected HH:MM)"))?;
    let mins = u16::try_from(time.num_seconds_from_midnight() / 60).unwrap_or(0);
    if mins >= 1440 {
        return Err("start_time must be within 00:00–23:59".into());
    }
    Ok(mins)
}

#[tauri::command]
pub async fn rail_apply_actions(
    app: AppHandle,
    actions: RailActionsPlan,
) -> Result<RailActionsResult, String> {
    if actions.is_empty() {
        return Err("No actions selected to apply.".into());
    }
    let mut applied_count = 0usize;
    let mut summaries = Vec::new();
    let mut touched_obsidian = false;
    let mut touched_today = false;
    let today_date = Local::now().date_naive();

    for event in &actions.calendar_events {
        let day_str = if event.date.trim().is_empty() {
            today_date.format("%Y-%m-%d").to_string()
        } else {
            event.date.trim().to_owned()
        };
        let date = parse_day(&day_str)?;
        let start_minute = parse_hh_mm(&event.start_time)?;
        let duration = event.duration_mins.clamp(15, 720);
        let end_minute = start_minute.saturating_add(duration).min(1440);
        if end_minute <= start_minute {
            return Err(format!("Event \"{}\" ends after midnight.", event.title));
        }
        let start_dt = date
            .and_hms_opt(u32::from(start_minute / 60), u32::from(start_minute % 60), 0)
            .ok_or_else(|| "Invalid event start time".to_owned())?;
        let start_local = Local
            .from_local_datetime(&start_dt)
            .earliest()
            .ok_or_else(|| "Could not map local event time".to_owned())?;
        let start_ms = start_local.timestamp_millis();
        let end_ms = start_ms + i64::from(end_minute - start_minute) * 60_000;
        today_schedule(
            app.clone(),
            ScheduleRequest {
                day: day_str.clone(),
                title: event.title.clone(),
                start_minute,
                end_minute,
                start: start_ms,
                end: end_ms,
                task_id: None,
            },
        )
        .await?;
        applied_count += 1;
        touched_today = true;
        summaries.push(format!("Scheduled {} ({} {})", event.title.trim(), day_str, event.start_time.trim()));
    }

    for reminder in &actions.reminders {
        let day_str = reminder
            .due_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| today_date.format("%Y-%m-%d").to_string());
        parse_day(&day_str)?;
        let duration = reminder.duration_mins.clamp(15, 720);
        today_add(
            app.clone(),
            reminder.title.clone(),
            duration,
            Some(day_str.clone()),
        )
        .await?;
        applied_count += 1;
        touched_today = true;
        summaries.push(format!("Added task {}", reminder.title.trim()));
    }

    for task in &actions.obsidian_tasks {
        let content = task.content.trim();
        if content.is_empty() {
            continue;
        }
        let target = task.target.trim();
        if target.is_empty() || target.eq_ignore_ascii_case("daily_note") {
            let res = obsidian_append_daily_note(app.clone(), content.to_owned())?;
            summaries.push(format!("Appended task to {}", res.rel_path));
        } else {
            apply_obsidian_edit(
                app.clone(),
                ObsidianEditPlan {
                    target_path: target.to_owned(),
                    summary: "Add task".into(),
                    operations: vec![ObsidianEditOp::AppendEnd {
                        content: content.to_owned(),
                    }],
                },
            )?;
            summaries.push(format!("Added task to {target}"));
        }
        applied_count += 1;
        touched_obsidian = true;
    }

    if !actions.memory_updates.is_empty() {
        let settings = load_settings(&app)?;
        let vault = canonical_vault(&settings)?;
        let manager = app.state::<ObsidianManager>();
        let rel = apply_memory_updates_in_vault(&vault, &manager, &settings, &actions.memory_updates)?;
        let _ = app.emit_to(LABEL, CHANGED, &settings);
        applied_count += actions.memory_updates.len();
        touched_obsidian = true;
        summaries.push(format!("Updated {rel}"));
    }

    if touched_today {
        let _ = app.emit_to(LABEL, crate::eventkit::CHANGED, ());
    }

    Ok(RailActionsResult {
        applied_count,
        summaries,
        touched_obsidian,
        touched_today,
    })
}

#[tauri::command]
pub fn preview_obsidian_edit(
    app: AppHandle,
    plan: ObsidianEditPlan,
) -> Result<ObsidianEditPreview, String> {
    let settings = load_settings(&app)?;
    let vault = canonical_vault(&settings)?;
    let (_, _, _, preview) = build_preview(&vault, &plan)?;
    Ok(preview)
}

#[tauri::command]
pub fn apply_obsidian_edit(
    app: AppHandle,
    plan: ObsidianEditPlan,
) -> Result<ObsidianEditPreview, String> {
    let settings = load_settings(&app)?;
    let vault = canonical_vault(&settings)?;
    let (target, original, updated, preview) = build_preview(&vault, &plan)?;
    let manager = app.state::<ObsidianManager>();
    manager.save_undo(UndoEntry {
        rel_path: plan.target_path.clone(),
        original_bytes: Some(original.into_bytes()),
    })?;
    atomic_write(&target, updated.as_bytes())?;
    let _ = app.emit_to(LABEL, CHANGED, &settings);
    Ok(preview)
}

#[tauri::command]
pub fn undo_obsidian_edit(app: AppHandle) -> Result<String, String> {
    let settings = load_settings(&app)?;
    let vault = canonical_vault(&settings)?;
    let entry = app.state::<ObsidianManager>().take_undo()?;
    let rel = validate_rel_path(&entry.rel_path)?;
    let target = vault.join(&rel);
    ensure_path_within_vault(&vault, &target)?;
    match entry.original_bytes {
        Some(bytes) => atomic_write(&target, &bytes)?,
        None => {
            if target.exists() {
                fs::remove_file(&target)
                    .map_err(|e| format!("Failed to remove created note during undo: {e}"))?;
            }
        }
    }
    let _ = app.emit_to(LABEL, CHANGED, &settings);
    Ok(entry.rel_path)
}

#[tauri::command]
pub fn obsidian_append_daily_note(
    app: AppHandle,
    content: String,
) -> Result<DailyAppendResult, String> {
    let cleaned = strip_thinking(&content);
    let body = extract_edit_block(&cleaned)
        .map(|(_, text)| if text.is_empty() { cleaned.clone() } else { text })
        .unwrap_or(cleaned);
    let body = extract_rail_actions_block(&body)
        .map(|(_, text)| if text.is_empty() { body.clone() } else { text })
        .unwrap_or(body);
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("There is no content to append to the Daily Note.".into());
    }
    let settings = load_settings(&app)?;
    let vault = canonical_vault(&settings)?;
    let today = Local::now().date_naive();
    let (rel_path, target) =
        resolve_daily_note_path(&vault, &settings.daily_note_pattern, today)?;
    let manager = app.state::<ObsidianManager>();
    let existed = target.exists();
    if !existed && !settings.auto_create_daily {
        return Err(format!(
            "Daily Note \"{rel_path}\" does not exist (enable Auto-create Daily Note in Settings)."
        ));
    }

    let (original_bytes, next_text) = if existed {
        let orig = fs::read_to_string(&target)
            .map_err(|e| format!("Could not read Daily Note \"{rel_path}\": {e}"))?;
        let updated = apply_append_end(&orig, trimmed)?;
        (Some(orig.into_bytes()), updated)
    } else {
        let frontmatter = format!("---\ndate: {}\n---\n\n", today.format("%Y-%m-%d"));
        let updated = apply_append_end(&frontmatter, trimmed)?;
        (None, updated)
    };

    manager.save_undo(UndoEntry {
        rel_path: rel_path.clone(),
        original_bytes,
    })?;
    atomic_write(&target, next_text.as_bytes())?;
    let _ = app.emit_to(LABEL, CHANGED, &settings);
    Ok(DailyAppendResult {
        rel_path,
        created: !existed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn scanner_ignores_hidden_dirs_and_sorts_markdown() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().canonicalize().unwrap();
        fs::create_dir_all(vault.join(".obsidian")).unwrap();
        fs::create_dir_all(vault.join(".trash")).unwrap();
        fs::create_dir_all(vault.join("Projects")).unwrap();
        fs::write(vault.join(".obsidian/workspace.md"), "# hidden").unwrap();
        fs::write(vault.join(".trash/deleted.md"), "# trash").unwrap();
        fs::write(vault.join("Inbox.md"), "# Inbox").unwrap();
        fs::write(vault.join("Projects/Arch.md"), "# Arch").unwrap();
        fs::write(vault.join("Projects/diagram.png"), b"png").unwrap();

        let notes = scan_vault(&vault);
        let paths: Vec<_> = notes.iter().map(|n| n.rel_path.as_str()).collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&"Inbox.md"));
        assert!(paths.contains(&"Projects/Arch.md"));
    }

    #[test]
    fn path_validation_blocks_traversal_and_non_markdown() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().canonicalize().unwrap();
        fs::write(vault.join("Note.md"), "ok").unwrap();
        assert!(resolve_existing_note(&vault, "Note.md").is_ok());
        assert!(resolve_existing_note(&vault, "../secret.md").is_err());
        assert!(resolve_existing_note(&vault, "/etc/passwd").is_err());
        assert!(resolve_existing_note(&vault, ".obsidian/app.md").is_err());
        assert!(validate_rel_path("image.png").is_err());
    }

    #[test]
    fn strip_thinking_and_extract_edit_block_handle_qwen3_output() {
        let raw = "<think>\nLet me analyze...\n</think>\nAdded task.\n\n```obsidian-edit\n{\"target_path\":\"Note.md\",\"summary\":\"Add task\",\"operations\":[{\"op\":\"append_end\",\"content\":\"- [ ] Ship\"}]}\n```";
        let clean = strip_thinking(raw);
        assert!(!clean.contains("<think>"));
        let (json_body, prose) = extract_edit_block(&clean).unwrap();
        assert_eq!(prose, "Added task.");
        let plan: ObsidianEditPlan = serde_json::from_str(&json_body).unwrap();
        assert_eq!(plan.target_path, "Note.md");
        assert_eq!(plan.operations.len(), 1);
    }

    #[test]
    fn patch_engine_preserves_frontmatter_and_wikilinks_and_rejects_bad_matches() {
        let original = "---\ntitle: Architecture\ntags: [core, #ops]\n---\n\nSee [[Roadmap]] and ![[diagram.png]].\n\n## Tasks\n- [x] Init\n\n## Notes\nKeep this.\n";
        let ops = vec![
            ObsidianEditOp::AppendUnderHeading {
                heading: "## Tasks".into(),
                content: "- [ ] Add [[Obsidian]] support".into(),
            },
            ObsidianEditOp::ReplaceExact {
                search: "Keep this.".into(),
                replace: "Keep this with [[Backlink]].".into(),
            },
        ];
        let updated = apply_operations(original, "Arch.md", &ops).unwrap();
        assert!(updated.starts_with("---\ntitle: Architecture\ntags: [core, #ops]\n---\n"));
        assert!(updated.contains("See [[Roadmap]] and ![[diagram.png]]."));
        assert!(updated.contains("## Tasks\n- [x] Init\n- [ ] Add [[Obsidian]] support\n\n## Notes"));
        assert!(updated.contains("Keep this with [[Backlink]]."));

        // Non-unique or missing replace_exact must fail cleanly.
        let dup_note = "item\nitem\n";
        assert!(apply_operations(
            dup_note,
            "Dup.md",
            &[ObsidianEditOp::ReplaceExact {
                search: "item".into(),
                replace: "changed".into(),
            }]
        )
        .is_err());
        assert!(apply_operations(
            dup_note,
            "Dup.md",
            &[ObsidianEditOp::ReplaceExact {
                search: "missing".into(),
                replace: "changed".into(),
            }]
        )
        .is_err());
    }

    #[test]
    fn atomic_apply_and_one_step_undo_restore_exact_bytes() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().join("vault");
        let app_data = dir.path().join("data");
        fs::create_dir_all(&vault).unwrap();
        let note = vault.join("Test.md");
        let initial = "---\nstatus: draft\n---\n\nHello [[World]]\n";
        fs::write(&note, initial).unwrap();

        let manager = ObsidianManager::new(app_data);
        let updated = apply_operations(
            initial,
            "Test.md",
            &[ObsidianEditOp::AppendEnd {
                content: "- [ ] Follow up".into(),
            }],
        )
        .unwrap();
        manager
            .save_undo(UndoEntry {
                rel_path: "Test.md".into(),
                original_bytes: Some(initial.as_bytes().to_vec()),
            })
            .unwrap();
        atomic_write(&note, updated.as_bytes()).unwrap();
        assert!(fs::read_to_string(&note).unwrap().contains("- [ ] Follow up"));

        let entry = manager.take_undo().unwrap();
        atomic_write(&vault.join(&entry.rel_path), &entry.original_bytes.unwrap()).unwrap();
        assert_eq!(fs::read_to_string(&note).unwrap(), initial);
    }

    #[test]
    fn daily_note_pattern_resolves_and_blocks_traversal() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().canonicalize().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let (rel, full) = resolve_daily_note_path(&vault, "Daily/{{YYYY-MM-DD}}.md", date).unwrap();
        assert_eq!(rel, "Daily/2026-12-08.md");
        assert_eq!(full, vault.join("Daily/2026-12-08.md"));
        assert!(resolve_daily_note_path(&vault, "../{{YYYY-MM-DD}}.md", date).is_err());
    }

    #[test]
    fn memory_note_initializes_with_frontmatter_and_appends_under_headings() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().canonicalize().unwrap();
        let manager = ObsidianManager::new(dir.path().join("data"));
        let settings = ObsidianSettings {
            vault_path: vault.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let updates = vec![
            RailMemoryUpdateAction {
                heading: "## Preferences & Workflow".into(),
                content: "- Prefers Tauri v2 + Rust".into(),
            },
            RailMemoryUpdateAction {
                heading: "## Active Projects & Context".into(),
                content: "- Building Janus".into(),
            },
        ];
        let rel = apply_memory_updates_in_vault(&vault, &manager, &settings, &updates).unwrap();
        assert_eq!(rel, "Janus/Memory.md");
        let text = fs::read_to_string(vault.join(&rel)).unwrap();
        assert!(text.starts_with("---\nupdated: "));
        assert!(text.contains("## Preferences & Workflow\n- Prefers Tauri v2 + Rust"));
        assert!(text.contains("## Active Projects & Context\n- Building Janus"));
        assert!(text.contains("## Notes & Facts"));

        // 1-step undo removes newly created Memory.md.
        let entry = manager.take_undo().unwrap();
        assert!(entry.original_bytes.is_none());
    }

    #[test]
    fn extract_rail_actions_and_obsidian_edit_coexist_after_stripping_think() {
        let raw = "<think>reasoning</think>\nScheduled and updated note.\n\n```obsidian-edit\n{\"target_path\":\"Note.md\",\"summary\":\"Update\",\"operations\":[{\"op\":\"append_end\",\"content\":\"- [ ] Item\"}]}\n```\n\n```rail-actions\n{\"calendar_events\":[{\"title\":\"Deep Work\",\"date\":\"2026-12-09\",\"start_time\":\"14:00\",\"duration_mins\":60}],\"reminders\":[],\"obsidian_tasks\":[],\"memory_updates\":[{\"heading\":\"## Preferences & Workflow\",\"content\":\"- Prefers morning focus\"}]}\n```";
        let clean = strip_thinking(raw);
        let (actions_json, after_actions) = extract_rail_actions_block(&clean).unwrap();
        let actions: RailActionsPlan = serde_json::from_str(&actions_json).unwrap();
        assert_eq!(actions.calendar_events.len(), 1);
        assert_eq!(actions.memory_updates.len(), 1);
        let (edit_json, prose) = extract_edit_block(&after_actions).unwrap();
        let plan: ObsidianEditPlan = serde_json::from_str(&edit_json).unwrap();
        assert_eq!(plan.target_path, "Note.md");
        assert_eq!(prose, "Scheduled and updated note.");
    }

    #[test]
    fn parse_start_time_and_memory_truncation_utf8_safe() {
        assert_eq!(parse_hh_mm("14:30").unwrap(), 14 * 60 + 30);
        assert!(parse_hh_mm("25:00").is_err());
        let multi = "測試".repeat(2000);
        let truncated = truncate_utf8(&multi, MAX_MEMORY_CONTEXT_BYTES);
        assert!(truncated.len() <= MAX_MEMORY_CONTEXT_BYTES);
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }

    #[test]
    fn memory_note_falls_back_to_legacy_edge_rail_path_when_janus_missing() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().canonicalize().unwrap();
        fs::create_dir_all(vault.join("Edge Rail")).unwrap();
        fs::write(
            vault.join("Edge Rail/Memory.md"),
            "## Preferences & Workflow\n- Legacy note\n",
        )
        .unwrap();

        let (rel, content) =
            read_memory_note_in_vault(&vault, DEFAULT_MEMORY_NOTE_PATH).unwrap();
        assert_eq!(rel, "Edge Rail/Memory.md");
        assert!(content.contains("Legacy note"));

        fs::create_dir_all(vault.join("Janus")).unwrap();
        fs::write(
            vault.join("Janus/Memory.md"),
            "## Preferences & Workflow\n- New Janus note\n",
        )
        .unwrap();

        let (rel, content) =
            read_memory_note_in_vault(&vault, DEFAULT_MEMORY_NOTE_PATH).unwrap();
        assert_eq!(rel, "Janus/Memory.md");
        assert!(content.contains("New Janus note"));
    }
}
