//! `[openers]`: a file picked in the explorer or the finder whose extension
//! has a configured program is handed to it instead of opened as text.

use crate::editor::{Editor, Mode};
use crate::finder::FinderItem;
use crate::terminal::{
    open_explorer_file_with, open_finder_file_with, toggle_or_open_explorer_selection,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

struct Project {
    root: PathBuf,
    notes: PathBuf,
    pdf: PathBuf,
}

impl Project {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "nevi_file_openers_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let notes = root.join("notes.md");
        std::fs::write(&notes, "notes\n").unwrap();
        // Not UTF-8, like a real PDF: opening it as text would fail.
        let pdf = root.join("doc.pdf");
        std::fs::write(&pdf, [0x25, 0x50, 0x44, 0x46, 0xff, 0xfe]).unwrap();
        Self { root, notes, pdf }
    }

    /// An editor on `notes.md` with the explorer focused on `doc.pdf`.
    fn editor(&self, opener: &str) -> Editor {
        let mut editor = Editor::default();
        editor
            .settings
            .openers
            .insert("pdf".to_string(), opener.to_string());
        editor.set_project_root(self.root.clone());
        editor.open_file(self.notes.clone()).unwrap();
        editor.cursor.col = 2;
        editor.open_explorer();
        editor.explorer.selected = editor
            .explorer
            .flat_view
            .iter()
            .position(|node| node.path == self.pdf)
            .expect("doc.pdf in the explorer");
        editor
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn assert_still_on_notes(editor: &Editor, project: &Project) {
    assert_eq!(editor.buffer_count(), 1);
    assert_eq!(editor.buffer().path.as_ref(), Some(&project.notes));
    assert_eq!(editor.cursor.col, 2);
}

#[test]
fn explorer_pick_with_an_opener_launches_it_and_keeps_explorer_focus() {
    let project = Project::new("explorer_ok");
    let mut editor = project.editor("zathura");
    let launched = RefCell::new(None);

    open_explorer_file_with(&mut editor, project.pdf.clone(), |program, path| {
        *launched.borrow_mut() = Some((program.to_string(), path.to_path_buf()));
        Ok(())
    });

    assert_eq!(
        launched.into_inner(),
        Some(("zathura".to_string(), project.pdf.clone()))
    );
    assert_eq!(
        editor.status_message.as_deref(),
        Some("Opened doc.pdf with zathura")
    );
    assert_eq!(editor.mode, Mode::Explorer);
    assert_still_on_notes(&editor, &project);
}

// Uses the real launcher with a program that does not exist, so nothing
// starts. The file must not be opened as text after the failure.
#[test]
fn explorer_pick_with_a_missing_opener_reports_it_and_opens_nothing() {
    let project = Project::new("explorer_missing");
    let program = "nevi-no-such-opener-6f1c2b";
    let mut editor = project.editor(program);

    toggle_or_open_explorer_selection(&mut editor);

    assert_eq!(
        editor.status_message.as_deref(),
        Some(format!("Couldn't open doc.pdf: {program} not found").as_str())
    );
    assert_eq!(editor.mode, Mode::Explorer);
    assert_still_on_notes(&editor, &project);
}

#[test]
fn explorer_pick_without_a_matching_opener_opens_text_as_before() {
    let project = Project::new("explorer_text");
    let mut editor = project.editor("zathura");
    let readme = project.root.join("README.MD");
    std::fs::write(&readme, "hello\n").unwrap();

    open_explorer_file_with(&mut editor, readme.clone(), |_, _| {
        panic!("no opener is configured for .md")
    });

    assert_eq!(editor.buffer().path.as_ref(), Some(&readme));
    assert_eq!(editor.buffer().content(), "hello\n");
    assert_eq!(editor.mode, Mode::Normal);
}

#[test]
fn finder_file_pick_with_an_opener_launches_it() {
    let project = Project::new("finder_ok");
    let mut editor = project.editor("zathura");
    editor.mode = Mode::Normal;
    let launched = RefCell::new(None::<PathBuf>);

    let item = FinderItem::new("doc.pdf".to_string(), project.pdf.clone());
    open_finder_file_with(&mut editor, item, |_, path: &Path| {
        *launched.borrow_mut() = Some(path.to_path_buf());
        Ok(())
    });

    assert_eq!(launched.into_inner(), Some(project.pdf.clone()));
    assert_eq!(
        editor.status_message.as_deref(),
        Some("Opened doc.pdf with zathura")
    );
    assert_still_on_notes(&editor, &project);
}

#[test]
fn finder_grep_result_opens_as_text_at_its_line_even_with_an_opener() {
    let project = Project::new("finder_grep");
    let mut editor = project.editor("zathura");
    editor.mode = Mode::Normal;
    let notes_pdf = project.root.join("notes.pdf");
    std::fs::write(&notes_pdf, "one\ntwo\nthree\n").unwrap();

    let item = FinderItem::new("two".to_string(), notes_pdf.clone())
        .with_line(2)
        .with_col(1);
    open_finder_file_with(&mut editor, item, |_, _| {
        panic!("a grep result never goes to an opener")
    });

    assert_eq!(editor.buffer().path.as_ref(), Some(&notes_pdf));
    assert_eq!((editor.cursor.line, editor.cursor.col), (1, 1));
}
