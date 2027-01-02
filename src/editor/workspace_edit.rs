//! Applying a multi-file edit across the workspace: a language server's
//! rename, or a `:ProjectReplace` preview. Like Neovim, a file that is open
//! in any buffer is edited in that buffer and left for the user to save; only
//! files that are not open are rewritten on disk. Writing an open file on
//! disk instead would leave the buffer stale, and saving it later would
//! silently drop the edit.

use super::buffer::{regular_file_metadata, write_file_atomically};
use super::{Cursor, Editor, Mode, VisualSelection, project_replace_display_path};
use crate::lsp::types::TextEdit;
use crate::project_replace::ProjectReplaceFile;
use std::cmp::Reverse;
use std::path::Path;

/// What a workspace edit changed, for the status line and the LSP sync.
#[derive(Debug, Default)]
pub struct WorkspaceEditOutcome {
    pub total_edits: usize,
    pub skipped_edits: usize,
    pub files_changed: usize,
    /// The current buffer was edited, so the server needs a didChange for it.
    pub current_buffer_changed: bool,
    /// Open buffers other than the current one that now hold unsaved edits.
    pub other_buffers_modified: usize,
    /// One "path: reason" entry per file that could not be edited.
    pub errors: Vec<String>,
}

impl WorkspaceEditOutcome {
    /// Counts and unsaved-buffer hints for the rename status line.
    pub fn summary(&self) -> String {
        let mut message = format!(
            "Renamed: {} edits in {} file(s)",
            self.total_edits, self.files_changed
        );
        if self.skipped_edits > 0 {
            message.push_str(&format!(", {} skipped", self.skipped_edits));
        }
        if self.other_buffers_modified > 0 {
            message.push_str(&format!(
                ", {} other buffer(s) unsaved (:wa)",
                self.other_buffers_modified
            ));
        }
        message
    }

    /// Status line for an edit with a title: a code action, or an edit the
    /// server asked for.
    pub fn titled_summary(&self, title: &str) -> String {
        let mut message = if self.total_edits > 0 {
            format!(
                "Applied '{}' ({} edits in {} file(s))",
                title, self.total_edits, self.files_changed
            )
        } else {
            format!("Action '{}' applied no edits", title)
        };
        if self.skipped_edits > 0 {
            message.push_str(&format!(", {} skipped", self.skipped_edits));
        }
        if !self.errors.is_empty() {
            message.push_str(&format!(
                ", failed to edit {} file(s): {}",
                self.errors.len(),
                self.errors.join("; ")
            ));
        }
        if self.other_buffers_modified > 0 {
            message.push_str(&format!(
                ", {} other buffer(s) unsaved (:wa)",
                self.other_buffers_modified
            ));
        }
        message
    }

    /// Nothing was skipped and no file failed.
    pub fn is_complete(&self) -> bool {
        self.skipped_edits == 0 && self.errors.is_empty()
    }
}

impl Editor {
    /// Apply edits grouped by file URI, as a rename returns them.
    pub fn apply_workspace_edit(
        &mut self,
        edits: &[(String, Vec<TextEdit>)],
    ) -> WorkspaceEditOutcome {
        self.apply_workspace_edit_inner(edits, false)
    }

    pub(super) fn apply_workspace_edit_inner(
        &mut self,
        edits: &[(String, Vec<TextEdit>)],
        follow_cursor: bool,
    ) -> WorkspaceEditOutcome {
        let mut outcome = WorkspaceEditOutcome::default();
        let mut other_buffers: Vec<usize> = Vec::new();

        for (uri, file_edits) in edits {
            if file_edits.is_empty() {
                continue;
            }
            let Some(path) = crate::lsp::uri_to_path(uri) else {
                outcome
                    .errors
                    .push(format!("{uri}: invalid or unsupported file URI"));
                continue;
            };
            let result = match self.buffer_index_for_path(&path) {
                // Buffer-level edits are no-ops on a read-only buffer, so
                // applying them would report a rename that never happened.
                Some(idx) if self.buffers[idx].is_read_only() => {
                    Err(anyhow::anyhow!("buffer is read-only"))
                }
                Some(idx) => {
                    let line_count = self.buffers[idx].len_lines();
                    let fits = |edit: &TextEdit| edit_range_fits(edit, line_count);
                    let filtered;
                    let edits = if file_edits.iter().all(fits) {
                        file_edits
                    } else {
                        filtered = file_edits.iter().filter(|e| fits(e)).cloned().collect();
                        &filtered
                    };
                    if !edits.is_empty() {
                        let positions = (follow_cursor && idx == self.current_buffer_idx)
                            .then(|| self.positions_after_edits(edits));
                        self.apply_text_edits_to_buffer(idx, edits);
                        if let Some((cursor, visual)) = positions {
                            self.cursor = cursor;
                            if self.mode.is_visual() {
                                self.visual = visual;
                            }
                            self.clamp_cursor();
                            self.scroll_to_cursor();
                        }
                        if idx == self.current_buffer_idx {
                            outcome.current_buffer_changed = true;
                        } else if !other_buffers.contains(&idx) {
                            other_buffers.push(idx);
                        }
                    }
                    Ok(edits.len())
                }
                None => apply_edits_to_file(&path, file_edits),
            };
            match result {
                Ok(count) => {
                    outcome.total_edits += count;
                    outcome.skipped_edits += file_edits.len() - count;
                    if count > 0 {
                        outcome.files_changed += 1;
                    }
                }
                Err(err) => outcome.errors.push(format!("{}: {}", path.display(), err)),
            }
        }

        outcome.other_buffers_modified = other_buffers.len();
        self.clamp_inactive_panes();
        // Any pane may show an edited buffer, not just the active one.
        self.render_damage.mark_full();
        // Edited buffers need new gutter signs and edited files need their
        // explorer marker, as after a project replace.
        if outcome.files_changed > 0 {
            self.refresh_git_state();
        }
        outcome
    }

    /// Apply an edit that a server asks for while it runs a picked command.
    /// It is checked first and refused whole, with the reason. The user may
    /// have gone on meanwhile, so the cursor and a selection stay at their
    /// text, and what holds places in the old text is closed.
    pub fn apply_server_edit(
        &mut self,
        edits: &[(String, Vec<TextEdit>)],
    ) -> Result<WorkspaceEditOutcome, String> {
        let mut current_edits: Vec<TextEdit> = Vec::new();
        for (uri, file_edits) in edits {
            if self.check_server_edit(uri, file_edits)? == Some(self.current_buffer_idx) {
                current_edits.extend_from_slice(file_edits);
            }
        }
        let (cursor, visual) = self.positions_after_edits(&current_edits);
        let outcome = self.apply_workspace_edit(edits);

        self.cursor = cursor;
        self.visual = visual;
        self.clamp_cursor();
        self.scroll_to_cursor();
        self.hide_code_actions_picker();
        self.completion.hide();
        self.signature_help = None;
        self.signature_help_trigger = None;
        self.copilot_ghost = None;
        self.pending_visual_block_edit = None;
        // The edit ended the undo step of an insert that was just started.
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            self.begin_change();
        }
        Ok(outcome)
    }

    fn positions_after_edits(&self, edits: &[TextEdit]) -> (Cursor, VisualSelection) {
        let edits = from_the_end(edits);
        let follow = |line: usize, col: usize| {
            edits.iter().fold((line, col), |position, edit| {
                match self.text_edit_buffer_range(edit) {
                    (_, end) if position < end => position,
                    _ => self.position_after_text_edit(position, edit),
                }
            })
        };
        let mut cursor = self.cursor;
        let mut visual = self.visual;
        (cursor.line, cursor.col) = follow(cursor.line, cursor.col);
        (visual.anchor_line, visual.anchor_col) = follow(visual.anchor_line, visual.anchor_col);
        (cursor, visual)
    }

    /// Whether all of a server's edits to one file can be applied; returns
    /// its buffer when it is open. The server knows the current file as it is
    /// in the buffer, any other file only as it is on disk.
    fn check_server_edit(&self, uri: &str, edits: &[TextEdit]) -> Result<Option<usize>, String> {
        let path = crate::lsp::uri_to_path(uri).ok_or_else(|| format!("{uri} is not a file"))?;
        let name = match &self.project_root {
            Some(root) => project_replace_display_path(root, &path),
            None => path.display().to_string(),
        };
        let open = self.buffer_index_for_path(&path);
        let line_count = match open.map(|idx| &self.buffers[idx]) {
            Some(buffer) if buffer.is_read_only() => return Err(format!("{name} is read-only")),
            Some(buffer) if open == Some(self.current_buffer_idx) => buffer.len_lines(),
            Some(buffer) if buffer.dirty => return Err(format!("{name} has unsaved changes")),
            Some(buffer) if buffer.has_external_changes() => {
                return Err(format!("{name} is newer on disk"));
            }
            Some(buffer) => buffer.len_lines(),
            None => read_for_edit(&path)
                .map_err(|err| format!("{name}: {err}"))?
                .len_lines(),
        };
        if !edits.iter().all(|edit| edit_range_fits(edit, line_count)) {
            return Err(format!("it is outside the text of {name}"));
        }
        Ok(open)
    }

    /// Apply the last `:ProjectReplace` preview. Every check that can refuse
    /// the apply runs before the first change. Returns the status line text;
    /// an error means nothing was changed, or only part of it (the message
    /// says which files failed).
    pub fn apply_project_replace_preview(&mut self) -> Result<String, String> {
        let mut preview = self
            .project_replace_preview
            .clone()
            .ok_or_else(|| "No project replace preview to apply".to_string())?;

        if preview.truncated {
            return Err(
                "Project replace preview was truncated; refine the pattern before applying"
                    .to_string(),
            );
        }
        if preview.total_replacements() == 0 {
            return Err("Project replace preview has no replacements".to_string());
        }

        let root = preview.root.clone();
        let name = |file: &ProjectReplaceFile| project_replace_display_path(&root, &file.path);
        let blocked = |file: &ProjectReplaceFile, reason: &str| {
            format!("Project replace blocked: {} {}", name(file), reason)
        };

        let mut open_buffers = Vec::with_capacity(preview.files.len());
        for file in &preview.files {
            let open = self.buffer_index_for_path(&file.path);
            if let Some(idx) = open {
                let buffer = &self.buffers[idx];
                // Buffer-level edits are no-ops on a read-only buffer.
                if buffer.is_read_only() {
                    return Err(blocked(file, "is open read-only"));
                }
                if buffer.dirty {
                    return Err(blocked(file, "has unsaved changes"));
                }
                if !buffer_holds_text(&buffer.content(), &file.original_content) {
                    return Err(blocked(file, "changed since preview"));
                }
            }
            let current = std::fs::read_to_string(&file.path)
                .map_err(|err| blocked(file, &format!("could not be read: {}", err)))?;
            if current != file.original_content {
                return Err(blocked(file, "changed since preview"));
            }
            open_buffers.push(open);
        }

        let mut replacements = 0;
        let mut files_changed = 0;
        let mut unsaved_buffers = 0;
        let mut errors = Vec::new();
        for (file, open) in preview.files.iter().zip(&open_buffers) {
            let result = match *open {
                Some(idx) => {
                    self.apply_text_edits_to_buffer(idx, &line_edits(file));
                    unsaved_buffers += 1;
                    Ok(())
                }
                None => write_file_atomically(&file.path, |writer| {
                    writer.write_all(file.new_content.as_bytes())?;
                    Ok(())
                }),
            };
            match result {
                Ok(()) => {
                    replacements += file.replacements;
                    files_changed += 1;
                }
                Err(err) => errors.push((file.path.clone(), format!("{}: {}", name(file), err))),
            }
        }

        self.clamp_inactive_panes();
        // Any pane may show an edited buffer, not just the active one.
        self.render_damage.mark_full();
        self.refresh_git_state();

        let mut message = format!(
            "Applied {} project replacement(s) in {} file(s)",
            replacements, files_changed
        );
        if unsaved_buffers > 0 {
            message.push_str(&format!(", {} buffer(s) unsaved (:wa)", unsaved_buffers));
        }
        if errors.is_empty() {
            self.project_replace_preview = None;
            return Ok(message);
        }

        // A failed write leaves its file untouched, so the preview still
        // matches it. Keep only those files: once the cause is fixed,
        // :ProjectReplaceApply finishes the job, while the files already
        // changed would only block it as "changed since preview".
        preview
            .files
            .retain(|file| errors.iter().any(|(path, _)| *path == file.path));
        self.project_replace_preview = Some(preview);
        let reasons: Vec<&str> = errors.iter().map(|(_, reason)| reason.as_str()).collect();
        Err(format!(
            "{}; failed to write {} file(s): {}. :ProjectReplaceApply retries them",
            message,
            errors.len(),
            reasons.join("; ")
        ))
    }

    /// `apply_text_edits` for any buffer. It only knows the current buffer,
    /// so the target is made current for the call and everything the call
    /// touches on the Editor is put back afterwards.
    fn apply_text_edits_to_buffer(&mut self, idx: usize, edits: &[TextEdit]) {
        if idx == self.current_buffer_idx {
            self.apply_text_edits(edits);
            return;
        }

        // The undo group records a cursor to return to; use a pane's view of
        // the buffer when one shows it.
        let target_cursor = self
            .panes
            .iter()
            .find(|pane| pane.buffer_idx == idx)
            .map(|pane| pane.cursor)
            .unwrap_or_default();

        self.save_current_undo_stack();
        let current_idx = std::mem::replace(&mut self.current_buffer_idx, idx);
        let cursor = std::mem::replace(&mut self.cursor, target_cursor);
        // The change list holds positions without a buffer, so an entry for
        // the other buffer would send g; to a wrong place in this one. The
        // edit timestamp drives the current buffer's syntax debounce.
        let change_list = std::mem::take(&mut self.change_list);
        let last_edit_at = self.last_edit_at;
        self.restore_current_undo_stack();

        self.apply_text_edits(edits);

        self.save_current_undo_stack();
        self.current_buffer_idx = current_idx;
        self.cursor = cursor;
        self.change_list = change_list;
        self.last_edit_at = last_edit_at;
        self.restore_current_undo_stack();
    }

    /// Keep panes other than the active one inside their buffer after an
    /// edit they did not make. The active pane is mirrored on the Editor and
    /// clamped there; these are only checked again when they are focused.
    fn clamp_inactive_panes(&mut self) {
        for (pane_idx, pane) in self.panes.iter_mut().enumerate() {
            if pane_idx == self.active_pane {
                continue;
            }
            let Some(buffer) = self.buffers.get(pane.buffer_idx) else {
                continue;
            };
            let last_line = buffer.addressable_line_count().saturating_sub(1);
            pane.cursor.line = pane.cursor.line.min(last_line);
            let max_col = buffer.line_len(pane.cursor.line).saturating_sub(1);
            pane.cursor.col = pane.cursor.col.min(max_col);
            pane.viewport_offset = pane.viewport_offset.min(pane.cursor.line);
        }
    }
}

// Check the original line count and raw positions before clamping columns.
// Otherwise a stale range can become an insertion at the end of the buffer.
fn edit_range_fits(edit: &TextEdit, line_count: usize) -> bool {
    edit.end_line < line_count && (edit.start_line, edit.start_col) <= (edit.end_line, edit.end_col)
}

/// LSP edits in the order to apply them: from the end backwards, so that the
/// positions of the rest stay right. An edit that starts where another one
/// ends goes first, and of several inserts at one place the last goes first,
/// which leaves them in the order the server gave.
pub(super) fn from_the_end(edits: &[TextEdit]) -> Vec<&TextEdit> {
    let mut sorted: Vec<&TextEdit> = edits.iter().rev().collect();
    sorted.sort_by_key(|e| Reverse((e.start_line, e.start_col, e.end_line, e.end_col)));
    sorted
}

fn read_for_edit(path: &Path) -> anyhow::Result<ropey::Rope> {
    regular_file_metadata(path)?;
    let content = std::fs::read_to_string(path)?;
    Ok(ropey::Rope::from_str(&content))
}

/// Apply LSP text edits to a file that is not open: read it, apply the edits
/// from the end backwards, and write it through the same atomic path as a
/// save (temp file, permissions kept, a symlink's target updated).
fn apply_edits_to_file(path: &Path, edits: &[TextEdit]) -> anyhow::Result<usize> {
    let mut text = read_for_edit(path)?;

    let line_count = text.len_lines();
    let mut applied = 0;
    for edit in from_the_end(edits) {
        if !edit_range_fits(edit, line_count) {
            continue;
        }
        let start = utf16_position_to_rope_char(&text, edit.start_line, edit.start_col);
        let end = utf16_position_to_rope_char(&text, edit.end_line, edit.end_col);

        if start < end || (start == end && !edit.new_text.is_empty()) {
            applied += 1;
            if start < end {
                text.remove(start..end);
            }
            if !edit.new_text.is_empty() {
                text.insert(start, &edit.new_text);
            }
        }
    }

    if applied == 0 {
        return Ok(0);
    }
    write_file_atomically(path, |writer| {
        text.write_to(writer)?;
        Ok(())
    })?;

    Ok(applied)
}

/// One edit per changed line, replacing the line body the preview matched.
/// The preview leaves line endings alone, so a CR before the newline stays.
fn line_edits(file: &ProjectReplaceFile) -> Vec<TextEdit> {
    file.line_previews
        .iter()
        .map(|line| TextEdit {
            start_line: line.line_number - 1,
            start_col: 0,
            end_line: line.line_number - 1,
            end_col: line.before.encode_utf16().count(),
            new_text: line.after.clone(),
        })
        .collect()
}

/// Whether a buffer still holds `text`. A buffer always ends in a newline
/// (Neovim's 'fixendofline'), so a file without one still matches.
fn buffer_holds_text(buffer_text: &str, text: &str) -> bool {
    buffer_text == text || (!text.ends_with('\n') && buffer_text.strip_suffix('\n') == Some(text))
}

fn utf16_position_to_rope_char(text: &ropey::Rope, line: usize, utf16_col: usize) -> usize {
    if line >= text.len_lines() {
        return text.len_chars();
    }

    let line_start = text.line_to_char(line);
    let line_text = text.line(line).to_string();
    let line_text = line_text.trim_end_matches('\n');
    let line_len = line_text.chars().count();
    let col = crate::copilot::utf16_to_utf8_col(line_text, utf16_col as u32).min(line_len);

    line_start + col
}

#[cfg(test)]
mod tests {
    use super::apply_edits_to_file;
    use crate::editor::{CopilotGhostText, Cursor, Editor};
    use crate::lsp::path_to_uri;
    use crate::lsp::types::{SignatureHelpResult, TextEdit};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.canonicalize().expect("canonical temp dir")
    }

    fn edit(line: usize, start_col: usize, end_col: usize, new_text: &str) -> TextEdit {
        TextEdit {
            start_line: line,
            start_col,
            end_line: line,
            end_col,
            new_text: new_text.to_string(),
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("read file")
    }

    // The rename reaches a file that is open in a background buffer with an
    // unsaved change. It used to be rewritten on disk from the old disk text,
    // so the buffer missed the rename and saving it later dropped it.
    #[test]
    fn rename_edits_an_open_background_buffer_instead_of_its_file() {
        let tmp = unique_temp_dir("nevi_ws_edit_background");
        let a = tmp.join("a.rs");
        let b = tmp.join("b.rs");
        std::fs::write(&a, "fn old() {}\n").expect("write a");
        std::fs::write(&b, "use old;\n").expect("write b");

        let mut editor = Editor::default();
        editor.open_file(b.clone()).expect("open b");
        editor.enter_insert_mode_end();
        editor.insert_char('!');
        editor.enter_normal_mode();
        editor.open_file(a.clone()).expect("open a");
        let b_idx = editor.buffer_index_for_path(&b).expect("b is open");

        let outcome = editor.apply_workspace_edit(&[
            (path_to_uri(&a), vec![edit(0, 3, 6, "new")]),
            (path_to_uri(&b), vec![edit(0, 4, 7, "new")]),
        ]);

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!((outcome.total_edits, outcome.files_changed), (2, 2));
        assert!(outcome.current_buffer_changed);
        assert_eq!(outcome.other_buffers_modified, 1);
        assert_eq!(
            outcome.summary(),
            "Renamed: 2 edits in 2 file(s), 1 other buffer(s) unsaved (:wa)"
        );
        assert_eq!(read(&b), "use old;\n", "an open file is not written");
        assert_eq!(editor.buffer().content(), "fn new() {}\n");

        assert!(editor.switch_to_buffer(b_idx));
        assert_eq!(editor.buffer().content(), "use new;!\n");
        assert!(editor.buffer().dirty);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.undo();
        assert_eq!(
            editor.buffer().content(),
            "use old;!\n",
            "one undo per rename"
        );
        editor.undo();
        assert_eq!(editor.buffer().content(), "use old;\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rename_in_the_current_buffer_is_one_undo_and_writes_nothing() {
        let tmp = unique_temp_dir("nevi_ws_edit_current");
        let a = tmp.join("a.rs");
        std::fs::write(&a, "fn old() { old() }\n").expect("write a");

        let mut editor = Editor::default();
        editor.open_file(a.clone()).expect("open a");
        editor.cursor.col = 11;
        let outcome = editor.apply_workspace_edit(&[(
            path_to_uri(&a),
            vec![edit(0, 3, 6, "longer"), edit(0, 11, 14, "longer")],
        )]);

        assert!(outcome.current_buffer_changed);
        assert_eq!(outcome.other_buffers_modified, 0);
        assert_eq!(outcome.summary(), "Renamed: 2 edits in 1 file(s)");
        assert_eq!(editor.buffer().content(), "fn longer() { longer() }\n");
        assert_eq!(editor.cursor.col, 11);
        assert!(editor.buffer().dirty);
        assert_eq!(read(&a), "fn old() { old() }\n");
        editor.undo();
        assert_eq!(editor.buffer().content(), "fn old() { old() }\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Saves write a temp file and rename it over the target; a rename into a
    // file that is not open now does the same, so the inode changes, the mode
    // is kept, and a symlink keeps pointing at its updated target.
    #[cfg(unix)]
    #[test]
    fn rename_writes_a_file_that_is_not_open_atomically() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let tmp = unique_temp_dir("nevi_ws_edit_disk");
        let plain = tmp.join("plain.rs");
        let target = tmp.join("target.rs");
        let link = tmp.join("link.rs");
        std::fs::write(&plain, "use old;\n").expect("write plain");
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o640))
            .expect("chmod plain");
        std::fs::write(&target, "use old;\n").expect("write target");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        let inode_before = std::fs::metadata(&plain).expect("stat").ino();

        let mut editor = Editor::default();
        let outcome = editor.apply_workspace_edit(&[
            (path_to_uri(&plain), vec![edit(0, 4, 7, "new")]),
            (path_to_uri(&link), vec![edit(0, 4, 7, "new")]),
        ]);

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(!outcome.current_buffer_changed);
        assert_eq!(outcome.other_buffers_modified, 0);
        assert_eq!(read(&plain), "use new;\n");
        let metadata = std::fs::metadata(&plain).expect("stat");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
        assert_ne!(metadata.ino(), inode_before, "written through a temp file");
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("lstat")
                .file_type()
                .is_symlink()
        );
        assert_eq!(read(&target), "use new;\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A server reports the path it resolved, which need not be the one the
    // buffer was opened with.
    #[cfg(unix)]
    #[test]
    fn rename_finds_a_buffer_opened_through_a_symlink() {
        let tmp = unique_temp_dir("nevi_ws_edit_symlink_buffer");
        let target = tmp.join("target.rs");
        let link = tmp.join("link.rs");
        std::fs::write(&target, "use old;\n").expect("write target");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        let mut editor = Editor::default();
        editor.open_file(link.clone()).expect("open link");
        assert_eq!(editor.buffer().path.as_deref(), Some(link.as_path()));
        let outcome =
            editor.apply_workspace_edit(&[(path_to_uri(&target), vec![edit(0, 4, 7, "new")])]);

        assert!(outcome.current_buffer_changed);
        assert_eq!(editor.buffer().content(), "use new;\n");
        assert_eq!(read(&target), "use old;\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rename_reports_a_read_only_open_buffer_without_touching_it() {
        let tmp = unique_temp_dir("nevi_ws_edit_read_only");
        let a = tmp.join("a.rs");
        let b = tmp.join("b.rs");
        std::fs::write(&a, "fn a() {}\n").expect("write a");
        std::fs::write(&b, "use old;\n").expect("write b");

        let mut editor = Editor::default();
        editor.open_file_read_only(b.clone()).expect("view b");
        editor.open_file(a).expect("open a");
        let outcome = editor.apply_workspace_edit(&[(path_to_uri(&b), vec![edit(0, 4, 7, "new")])]);

        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].ends_with("buffer is read-only"));
        assert_eq!(outcome.total_edits, 0);
        let b_idx = editor.buffer_index_for_path(&b).expect("b is open");
        assert_eq!(editor.buffers[b_idx].content(), "use old;\n");
        assert_eq!(read(&b), "use old;\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rename_keeps_a_pane_on_the_edited_buffer_inside_it() {
        let tmp = unique_temp_dir("nevi_ws_edit_pane");
        let a = tmp.join("a.rs");
        let b = tmp.join("b.rs");
        std::fs::write(&a, "fn a() {}\n").expect("write a");
        std::fs::write(&b, "one\ntwo\nthree long line\n").expect("write b");

        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.open_file(a).expect("open a");
        editor.vsplit(Some(b.clone())).expect("split b");
        editor.cursor = Cursor { line: 2, col: 10 };
        editor.viewport_offset = 2;
        editor.focus_pane(0);

        // Collapse b to a single short line.
        let outcome = editor.apply_workspace_edit(&[(
            path_to_uri(&b),
            vec![TextEdit {
                start_line: 0,
                start_col: 0,
                end_line: 3,
                end_col: 0,
                new_text: "x\n".to_string(),
            }],
        )]);

        assert_eq!(outcome.other_buffers_modified, 1);
        let pane = &editor.panes()[1];
        assert_eq!(editor.buffers[pane.buffer_idx].content(), "x\n");
        assert_eq!((pane.cursor.line, pane.cursor.col), (0, 0));
        assert_eq!(pane.viewport_offset, 0);

        editor.focus_pane(1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
        editor.undo();
        assert_eq!(editor.buffer().content(), "one\ntwo\nthree long line\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rename_skips_invalid_ranges_in_an_open_buffer() {
        let tmp = unique_temp_dir("nevi_partial_buffer_rename");
        let path = tmp.join("name.rs");
        std::fs::write(&path, "old x\n").unwrap();
        let mut editor = Editor::default();
        editor.open_file(path.clone()).unwrap();
        let edits = vec![edit(0, 0, 3, "new"), edit(0, 3, 1, "x"), edit(4, 0, 0, "x")];
        let outcome = editor.apply_workspace_edit(&[(path_to_uri(&path), edits)]);

        assert_eq!(editor.buffer().content(), "new x\n");
        assert_eq!(
            outcome.summary(),
            "Renamed: 1 edits in 1 file(s), 2 skipped"
        );
        editor.undo();
        assert_eq!(editor.buffer().content(), "old x\n");
        editor.redo();
        assert_eq!(editor.buffer().content(), "new x\n");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn rename_skips_a_reversed_range_before_clamping_columns() {
        let tmp = unique_temp_dir("nevi_skipped_buffer_rename");
        let path = tmp.join("name.rs");
        std::fs::write(&path, "abc\n").unwrap();
        let mut editor = Editor::default();
        editor.open_file(path.clone()).unwrap();
        let outcome =
            editor.apply_workspace_edit(&[(path_to_uri(&path), vec![edit(0, 9, 5, "x")])]);

        assert_eq!(
            outcome.summary(),
            "Renamed: 0 edits in 0 file(s), 1 skipped"
        );
        assert!(!outcome.current_buffer_changed);
        assert!(!editor.buffer().dirty);
        assert!(!editor.undo_stack.can_undo());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn rename_reports_only_edits_applied_to_an_unopened_file() {
        let tmp = unique_temp_dir("nevi_partial_rename");
        let path = tmp.join("name.rs");
        std::fs::write(&path, "old 🦀").unwrap();
        let edits = vec![edit(0, 0, 3, "new"), edit(0, 3, 1, "x"), edit(4, 0, 0, "x")];
        let outcome = Editor::default().apply_workspace_edit(&[(path_to_uri(&path), edits)]);
        assert_eq!(read(&path), "new 🦀");
        assert_eq!(
            outcome.summary(),
            "Renamed: 1 edits in 1 file(s), 2 skipped"
        );
        assert!(outcome.errors.is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn rename_leaves_the_file_untouched_when_all_edits_are_skipped() {
        let tmp = unique_temp_dir("nevi_skipped_rename");
        let path = tmp.join("name.rs");
        std::fs::write(&path, "abc").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        drop(file);
        let before = path.metadata().unwrap().modified().unwrap();
        let outcome = Editor::default()
            .apply_workspace_edit(&[(path_to_uri(&path), vec![edit(0, 3, 1, "x")])]);
        assert_eq!(path.metadata().unwrap().modified().unwrap(), before);
        assert_eq!(read(&path), "abc");
        assert_eq!(
            outcome.summary(),
            "Renamed: 0 edits in 0 file(s), 1 skipped"
        );
        std::fs::remove_dir_all(tmp).unwrap();
    }

    // What "Move to a new file" sends for a file whose first import goes away.
    #[test]
    fn touching_edits_land_the_same_in_an_open_buffer_and_a_file() {
        let tmp = unique_temp_dir("nevi_touching_edits");
        let text = "import a;\nimport b;\n";
        let remove_line = TextEdit {
            end_line: 1,
            ..edit(0, 0, 0, "")
        };
        for (edits, expected) in [
            (
                vec![remove_line, edit(1, 0, 0, "import c;\n")],
                "import c;\nimport b;\n",
            ),
            (
                vec![edit(0, 0, 0, "// 1\n"), edit(0, 0, 0, "// 2\n")],
                "// 1\n// 2\nimport a;\nimport b;\n",
            ),
            (
                vec![edit(0, 0, 6, "use"), edit(0, 0, 0, "// 1\n")],
                "// 1\nuse a;\nimport b;\n",
            ),
        ] {
            let path = tmp.join("use.ts");
            std::fs::write(&path, text).unwrap();
            let edits = [(path_to_uri(&path), edits)];

            let mut editor = Editor::default();
            editor.open_file(path.clone()).unwrap();
            editor.apply_workspace_edit(&edits);
            assert_eq!(editor.buffer().content(), expected);

            Editor::default().apply_workspace_edit(&edits);
            assert_eq!(read(&path), expected);
        }
        std::fs::remove_dir_all(tmp).unwrap();
    }

    fn press(editor: &mut Editor, keys: &str) {
        for key in keys.chars() {
            let key = match key {
                '\u{1b}' => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                'A'..='Z' => KeyEvent::new(KeyCode::Char(key), KeyModifiers::SHIFT),
                _ => KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE),
            };
            crate::terminal::handle_key(editor, key);
        }
    }

    // A command can answer after the user has gone on.
    #[test]
    fn a_server_edit_above_the_cursor_does_not_move_it_to_other_text() {
        let tmp = unique_temp_dir("nevi_server_edit_cursor");
        let path = tmp.join("main.rs");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let line_above = || edit(0, 0, 0, "use a;\n");
        let whole_text = |text| TextEdit {
            end_line: 3,
            ..edit(0, 0, 0, text)
        };
        for (before, server_edit, after, expected) in [
            ("jl", line_above(), "x", "use a;\none\nto\nthree\n"),
            (
                "jA",
                line_above(),
                "ab\u{1b}",
                "use a;\none\ntwoab\nthree\n",
            ),
            ("jR", line_above(), "XY\u{1b}", "use a;\none\nXYo\nthree\n"),
            ("jV", line_above(), "d", "use a;\none\nthree\n"),
            ("jV:", line_above(), "d", "use a;\none\nthree\n"),
            (
                "j",
                whole_text("ONE\nTWO\nTHREE\n"),
                "x",
                "ONE\nWO\nTHREE\n",
            ),
            ("jj", whole_text("ONE\n"), "x", "NE\n"),
        ] {
            let mut editor = Editor::default();
            editor.open_file(path.clone()).unwrap();
            press(&mut editor, before);
            let edits = [(path_to_uri(&path), vec![server_edit])];
            editor.apply_server_edit(&edits).expect("applied");
            let edited = editor.buffer().content();
            press(&mut editor, after);
            if before.ends_with(':') {
                let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                crate::terminal::handle_key(&mut editor, enter);
            }
            assert_eq!(editor.buffer().content(), expected, "{before}");

            // What was typed is one undo step, the edit is another one.
            editor.undo();
            assert_eq!(editor.buffer().content(), edited, "{before}");
            editor.undo();
            assert_eq!(editor.buffer().content(), "one\ntwo\nthree\n");
        }
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn a_server_edit_closes_what_holds_places_in_the_old_text() {
        let tmp = unique_temp_dir("nevi_server_edit_popups");
        let path = tmp.join("main.rs");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.open_file(path.clone()).unwrap();
        let ctrl_v = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL);
        crate::terminal::handle_key(&mut editor, ctrl_v);
        press(&mut editor, "jI");
        editor.show_code_actions_picker(Vec::new());
        editor.completion.active = true;
        editor.signature_help = Some(SignatureHelpResult {
            signatures: Vec::new(),
            active_signature: 0,
            active_parameter: None,
        });
        editor.signature_help_trigger = Some((0, 1));
        editor.copilot_ghost = Some(CopilotGhostText {
            inline_text: "ghost".to_string(),
            additional_lines: Vec::new(),
            trigger_line: 0,
            trigger_col: 0,
            count_display: String::new(),
        });

        let lines = "use a;\n".repeat(40);
        let edits = [(path_to_uri(&path), vec![edit(0, 0, 0, &lines)])];
        editor.apply_server_edit(&edits).expect("applied");

        assert!(editor.code_actions_picker.is_none());
        assert!(!editor.completion.active);
        assert!(editor.signature_help.is_none());
        assert_eq!(editor.signature_help_trigger, None);
        assert!(editor.copilot_ghost.is_none());
        assert!(editor.pending_visual_block_edit.is_none());
        // The cursor went down with its text, and the view with the cursor.
        assert_eq!(editor.cursor.line, 40);
        assert!(editor.viewport_offset > 28);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    // The edit to the first file is fine, but a server's edit is not applied
    // in part.
    #[test]
    fn a_server_edit_with_a_file_that_cannot_take_it_changes_nothing() {
        let tmp = unique_temp_dir("nevi_server_edit_refused");
        let path = |name: &str| tmp.join(name);
        for name in ["main.rs", "unsaved.rs", "newer.rs", "view.rs", "closed.rs"] {
            std::fs::write(path(name), "old text\n").unwrap();
        }
        let mut editor = Editor::default();
        editor.set_project_root(crate::paths::canonicalize(&tmp).unwrap());
        editor.open_file_read_only(path("view.rs")).unwrap();
        editor.open_file(path("unsaved.rs")).unwrap();
        make_dirty(&mut editor);
        editor.open_file(path("newer.rs")).unwrap();
        let newer = std::fs::File::options().write(true).open(path("newer.rs"));
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        newer.unwrap().set_modified(later).unwrap();
        editor.open_file(path("main.rs")).unwrap();

        for (name, line, reason) in [
            ("unsaved.rs", 0, "unsaved.rs has unsaved changes"),
            ("newer.rs", 0, "newer.rs is newer on disk"),
            ("view.rs", 0, "view.rs is read-only"),
            ("gone.rs", 0, "gone.rs: "),
            ("closed.rs", 9, "it is outside the text of closed.rs"),
        ] {
            let error = editor
                .apply_server_edit(&[
                    (path_to_uri(&path("main.rs")), vec![edit(0, 0, 3, "new")]),
                    (path_to_uri(&path(name)), vec![edit(line, 0, 3, "new")]),
                ])
                .expect_err("refused");
            assert!(error.starts_with(reason), "{error}");
            assert_eq!(editor.buffer().content(), "old text\n");
        }
        assert_eq!(read(&path("closed.rs")), "old text\n");
        let unsaved = editor.buffer_index_for_path(&path("unsaved.rs")).unwrap();
        assert_eq!(editor.buffers[unsaved].content(), "old text!\n");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn apply_edits_to_file_treats_columns_as_utf16_offsets() {
        let tmp = unique_temp_dir("nevi_disk_lsp_edit");
        let path = tmp.join("unicode.txt");
        std::fs::write(&path, "a😀b\n").expect("write file");

        let count = apply_edits_to_file(&path, &[edit(0, 3, 4, "X")]).expect("apply edits");

        assert_eq!(count, 1);
        assert_eq!(read(&path), "a😀X\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A rename from a language server can name any path; a device behind a
    // symlink is refused before it is read or written.
    #[cfg(unix)]
    #[test]
    fn apply_edits_to_file_refuses_a_symlink_to_a_device() {
        let tmp = unique_temp_dir("nevi_disk_lsp_edit_device");
        let link = tmp.join("zero.rs");
        std::os::unix::fs::symlink("/dev/null", &link).expect("symlink");

        let err =
            apply_edits_to_file(&link, &[edit(0, 0, 0, "X")]).expect_err("a device is not a file");

        assert_eq!(
            err.to_string(),
            format!("\"{}\" is not a file", link.display())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A temp folder with a `project` folder inside it (the editor's root)
    /// holding `files`. Tests put symlinks next to `project`, outside the
    /// root, so they reach a project file the way an outside path would.
    fn project(prefix: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, Editor) {
        let tmp = unique_temp_dir(prefix);
        let root = tmp.join("project");
        std::fs::create_dir_all(&root).expect("create project");
        for (name, content) in files {
            std::fs::write(root.join(name), content).expect("write project file");
        }
        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        (tmp, root, editor)
    }

    fn preview_old_to_new(editor: &mut Editor) {
        editor
            .preview_project_replace("old", "new", true)
            .expect("preview project replace");
    }

    fn make_dirty(editor: &mut Editor) {
        editor.enter_insert_mode_end();
        editor.insert_char('!');
        editor.enter_normal_mode();
    }

    // The unsaved-changes check compared paths exactly, so a buffer opened
    // through a symlink was missed and its file rewritten under it.
    #[cfg(unix)]
    #[test]
    fn project_replace_blocks_a_dirty_buffer_opened_through_a_symlink() {
        let (tmp, root, mut editor) =
            project("nevi_preplace_dirty_symlink", &[("note.txt", "old one\n")]);
        let link = tmp.join("link.txt");
        std::os::unix::fs::symlink(root.join("note.txt"), &link).expect("symlink");
        editor.open_file(link).expect("open link");
        make_dirty(&mut editor);

        preview_old_to_new(&mut editor);
        let err = editor
            .apply_project_replace_preview()
            .expect_err("a dirty buffer blocks the apply");

        assert_eq!(err, "Project replace blocked: note.txt has unsaved changes");
        assert_eq!(read(&root.join("note.txt")), "old one\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "fixture climbs from the cwd to '/'; no relative path crosses drives; see WINDOWS.md"
    )]
    fn project_replace_blocks_a_dirty_buffer_opened_with_a_relative_path() {
        let (tmp, root, mut editor) =
            project("nevi_preplace_dirty_relative", &[("note.txt", "old one\n")]);
        // Climb from the working directory to the filesystem root, then down
        // to the file, without changing the shared working directory.
        let cwd = std::env::current_dir().expect("cwd");
        let ups = cwd.components().skip(1).count();
        let path = root.join("note.txt");
        let relative =
            PathBuf::from("../".repeat(ups)).join(path.strip_prefix("/").unwrap_or(&path));
        assert!(relative.is_relative());
        editor.open_file(relative).expect("open relative path");
        assert_ne!(editor.buffer().path.as_deref(), Some(path.as_path()));
        make_dirty(&mut editor);

        preview_old_to_new(&mut editor);
        let err = editor
            .apply_project_replace_preview()
            .expect_err("a dirty buffer blocks the apply");

        assert_eq!(err, "Project replace blocked: note.txt has unsaved changes");
        assert_eq!(read(&path), "old one\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // An open file is edited in its buffer as one undo step and left for the
    // user to save. It used to be written on disk and reloaded, which cleared
    // its undo history.
    #[test]
    fn project_replace_edits_a_clean_open_buffer_as_one_undo_step() {
        let (tmp, root, mut editor) = project(
            "nevi_preplace_clean",
            &[("note.rs", "old one\nkeep\nold old\n")],
        );
        let path = root.join("note.rs");
        editor.open_file(path.clone()).expect("open note");
        let idx = editor.buffer_index_for_path(&path).expect("note is open");

        preview_old_to_new(&mut editor);
        let message = editor.apply_project_replace_preview().expect("apply");

        assert_eq!(
            message,
            "Applied 3 project replacement(s) in 1 file(s), 1 buffer(s) unsaved (:wa)"
        );
        assert_eq!(read(&path), "old one\nkeep\nold old\n", "not written");
        assert!(editor.switch_to_buffer(idx));
        assert_eq!(editor.buffer().content(), "new one\nkeep\nnew new\n");
        assert!(editor.buffer().dirty);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.undo();
        assert_eq!(editor.buffer().content(), "old one\nkeep\nold old\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A buffer always ends in a newline, so a file without one must still
    // count as unchanged, and the CR of a CRLF line must survive the edit.
    #[test]
    fn project_replace_edits_a_crlf_buffer_without_a_final_newline() {
        let (tmp, root, mut editor) =
            project("nevi_preplace_crlf", &[("note.txt", "old one\r\nold")]);
        let path = root.join("note.txt");
        editor.open_file(path.clone()).expect("open note");
        let idx = editor.buffer_index_for_path(&path).expect("note is open");

        preview_old_to_new(&mut editor);
        editor.apply_project_replace_preview().expect("apply");

        assert_eq!(editor.buffers[idx].content(), "new one\r\nnew\n");
        assert_eq!(read(&path), "old one\r\nold");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Files that are not open go through the save path: a temp file renamed
    // over the target, so the inode changes and the mode is kept.
    #[cfg(unix)]
    #[test]
    fn project_replace_writes_a_file_that_is_not_open_atomically() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let (tmp, root, mut editor) = project("nevi_preplace_disk", &[("note.txt", "old one\n")]);
        let path = root.join("note.txt");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        let inode_before = std::fs::metadata(&path).expect("stat").ino();

        preview_old_to_new(&mut editor);
        let message = editor.apply_project_replace_preview().expect("apply");

        assert_eq!(message, "Applied 1 project replacement(s) in 1 file(s)");
        assert_eq!(read(&path), "new one\n");
        let metadata = std::fs::metadata(&path).expect("stat");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
        assert_ne!(metadata.ino(), inode_before, "written through a temp file");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // The reload after the write compared paths exactly too, so a clean
    // buffer opened through a symlink kept showing the old text.
    #[cfg(unix)]
    #[test]
    fn project_replace_edits_a_clean_buffer_opened_through_a_symlink() {
        let (tmp, root, mut editor) =
            project("nevi_preplace_clean_symlink", &[("note.txt", "old one\n")]);
        let link = tmp.join("link.txt");
        std::os::unix::fs::symlink(root.join("note.txt"), &link).expect("symlink");
        editor.open_file(link.clone()).expect("open link");
        let idx = editor.buffer_index_for_path(&link).expect("link is open");

        preview_old_to_new(&mut editor);
        editor.apply_project_replace_preview().expect("apply");

        assert_eq!(editor.buffers[idx].content(), "new one\n");
        assert!(editor.buffers[idx].dirty);
        assert_eq!(read(&root.join("note.txt")), "old one\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn project_replace_edits_a_background_buffer_without_touching_the_current_one() {
        let (tmp, root, mut editor) = project(
            "nevi_preplace_background",
            &[
                ("target.txt", "old one\n"),
                ("current.txt", "alpha\nbeta\n"),
            ],
        );
        let target = root.join("target.txt");
        let current = root.join("current.txt");
        editor.open_file(target.clone()).expect("open target");
        let target_idx = editor
            .buffer_index_for_path(&target)
            .expect("target is open");
        editor.open_file(current.clone()).expect("open current");
        let current_idx = editor
            .buffer_index_for_path(&current)
            .expect("current is open");
        make_dirty(&mut editor);

        preview_old_to_new(&mut editor);
        assert!(editor.switch_to_buffer(current_idx));
        editor.cursor = Cursor { line: 1, col: 2 };
        let change_list = format!("{:?}", editor.change_list);

        editor.apply_project_replace_preview().expect("apply");

        assert_eq!(editor.current_buffer_index(), current_idx);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
        assert_eq!(format!("{:?}", editor.change_list), change_list);
        assert_eq!(editor.buffer().content(), "alpha!\nbeta\n");
        editor.undo();
        assert_eq!(editor.buffer().content(), "alpha\nbeta\n", "its own undo");

        assert!(editor.switch_to_buffer(target_idx));
        assert_eq!(editor.buffer().content(), "new one\n");
        editor.undo();
        assert_eq!(editor.buffer().content(), "old one\n");
        assert_eq!(read(&target), "old one\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A read-only buffer ignores edits, so changing it would report a replace
    // that never happened.
    #[test]
    fn project_replace_blocks_a_read_only_open_buffer() {
        let (tmp, root, mut editor) =
            project("nevi_preplace_read_only", &[("note.txt", "old one\n")]);
        let path = root.join("note.txt");
        editor.open_file_read_only(path.clone()).expect("view note");
        let idx = editor.buffer_index_for_path(&path).expect("note is open");

        preview_old_to_new(&mut editor);
        let err = editor
            .apply_project_replace_preview()
            .expect_err("a read-only buffer blocks the apply");

        assert_eq!(err, "Project replace blocked: note.txt is open read-only");
        assert_eq!(editor.buffers[idx].content(), "old one\n");
        assert_eq!(read(&path), "old one\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A file name that fits the filesystem but leaves no room for the save
    // temp file's suffix fails the write on every platform, even as root.
    // The other files are still applied and the failure is reported.
    #[test]
    fn project_replace_reports_a_failed_write_and_keeps_going() {
        let long_name = format!("{}.txt", "x".repeat(246));
        let (tmp, root, mut editor) = project(
            "nevi_preplace_write_failure",
            &[
                ("a.txt", "old a\n"),
                (long_name.as_str(), "old long\n"),
                ("z.txt", "old z\n"),
            ],
        );

        preview_old_to_new(&mut editor);
        let err = editor
            .apply_project_replace_preview()
            .expect_err("one write fails");

        assert!(
            err.starts_with(&format!(
                "Applied 2 project replacement(s) in 2 file(s); failed to write 1 file(s): {}: ",
                long_name
            )),
            "{err}"
        );
        assert!(
            err.ends_with(". :ProjectReplaceApply retries them"),
            "{err}"
        );
        assert_eq!(read(&root.join("a.txt")), "new a\n");
        assert_eq!(read(&root.join(&long_name)), "old long\n");
        assert_eq!(read(&root.join("z.txt")), "new z\n");
        let retry = editor.project_replace_preview.as_ref().expect("kept");
        assert_eq!(retry.files.len(), 1);
        assert_eq!(retry.files[0].path, root.join(&long_name));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
