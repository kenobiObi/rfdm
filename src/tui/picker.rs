//! File selection dialog for torrents: a tree of folders and files with check boxes,
//! a name filter and running totals (like the file list of Free Download Manager).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::model::{DownloadId, NewDownload, TorrentFile};

/// What happens when the selection is confirmed.
pub enum PickerPurpose {
    /// A torrent that is about to be added.
    New { source: String, template: NewDownload },
    /// A torrent that is already in the list.
    Existing(DownloadId),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub depth: usize,
    pub name: String,
    /// Index into `files` for file nodes; `None` for folders.
    pub file: Option<usize>,
    /// One past the last node of this subtree.
    pub end: usize,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    None,
    Some,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerEvent {
    None,
    Confirm,
    Cancel,
}

pub struct FilePicker {
    pub title: String,
    pub files: Vec<TorrentFile>,
    pub nodes: Vec<Node>,
    pub collapsed: Vec<bool>,
    /// Position inside the list of visible rows.
    pub cursor: usize,
    pub filter: String,
    pub filtering: bool,
    pub note: String,
    pub purpose: PickerPurpose,
}

impl FilePicker {
    pub fn new(title: String, files: Vec<TorrentFile>, purpose: PickerPurpose) -> Self {
        let nodes = build_tree(&title, &files);
        let collapsed = vec![false; nodes.len()];
        Self { title, files, nodes, collapsed, cursor: 0, filter: String::new(), filtering: false, note: String::new(), purpose }
    }

    fn matches(&self, file: usize) -> bool {
        self.filter.is_empty() || self.files[file].path.to_lowercase().contains(&self.filter.to_lowercase())
    }

    fn parent(&self, node: usize) -> Option<usize> {
        let depth = self.nodes[node].depth;
        (0..node).rev().find(|&i| self.nodes[i].depth < depth)
    }

    /// Node indices of the rows currently shown.
    pub fn visible(&self) -> Vec<usize> {
        let n = self.nodes.len();
        if self.filter.is_empty() {
            let mut rows = Vec::new();
            let mut i = 0;
            while i < n {
                rows.push(i);
                i = if self.nodes[i].file.is_none() && self.collapsed[i] { self.nodes[i].end } else { i + 1 };
            }
            return rows;
        }
        let mut show = vec![false; n];
        for i in 0..n {
            if let Some(f) = self.nodes[i].file {
                if self.matches(f) {
                    show[i] = true;
                    let mut cur = i;
                    while let Some(p) = self.parent(cur) {
                        show[p] = true;
                        cur = p;
                    }
                }
            }
        }
        (0..n).filter(|&i| show[i]).collect()
    }

    /// File indices below a node (the node itself for files), limited to filter matches.
    fn files_under(&self, node: usize) -> Vec<usize> {
        let end = self.nodes[node].end;
        (node..end).filter_map(|i| self.nodes[i].file).filter(|&f| self.matches(f)).collect()
    }

    pub fn check_state(&self, node: usize) -> Check {
        let all: Vec<usize> = (node..self.nodes[node].end).filter_map(|i| self.nodes[i].file).collect();
        let selected = all.iter().filter(|&&f| self.files[f].selected).count();
        match selected {
            0 => Check::None,
            n if n == all.len() => Check::All,
            _ => Check::Some,
        }
    }

    /// Files the user can see (padding files are hidden).
    pub fn shown_files(&self) -> impl Iterator<Item = &TorrentFile> {
        self.files.iter().filter(|f| !f.is_padding())
    }

    pub fn selected_count(&self) -> usize {
        self.shown_files().filter(|f| f.selected).count()
    }

    pub fn shown_count(&self) -> usize {
        self.shown_files().count()
    }

    pub fn selected_size(&self) -> u64 {
        self.shown_files().filter(|f| f.selected).map(|f| f.size).sum()
    }

    pub fn total_size(&self) -> u64 {
        self.shown_files().map(|f| f.size).sum()
    }

    fn toggle(&mut self, node: usize) {
        let targets = self.files_under(node);
        let all_selected = targets.iter().all(|&f| self.files[f].selected);
        for f in targets {
            self.files[f].selected = !all_selected;
        }
    }

    /// Selects every visible file, or clears them when they are all selected already.
    fn toggle_all_visible(&mut self) {
        let targets: Vec<usize> = self.visible().into_iter().filter_map(|i| self.nodes[i].file).collect();
        let all_selected = targets.iter().all(|&f| self.files[f].selected);
        for f in targets {
            self.files[f].selected = !all_selected;
        }
    }

    fn invert_visible(&mut self) {
        for f in self.visible().into_iter().filter_map(|i| self.nodes[i].file).collect::<Vec<_>>() {
            self.files[f].selected = !self.files[f].selected;
        }
    }

    fn move_cursor(&mut self, delta: i64) {
        let len = self.visible().len() as i64;
        if len > 0 {
            self.cursor = (self.cursor as i64 + delta).clamp(0, len - 1) as usize;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerEvent {
        let rows = self.visible();
        self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        let node = rows.get(self.cursor).copied();
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filtering = false;
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Up => self.move_cursor(-1),
                KeyCode::Down => self.move_cursor(1),
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.filter.push(c);
                    self.cursor = 0;
                }
                _ => {}
            }
            return PickerEvent::None;
        }
        self.note.clear();
        match key.code {
            KeyCode::Esc => {
                if self.filter.is_empty() {
                    return PickerEvent::Cancel;
                }
                self.filter.clear();
            }
            KeyCode::Enter => return PickerEvent::Confirm,
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-10),
            KeyCode::PageDown => self.move_cursor(10),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = rows.len().saturating_sub(1),
            KeyCode::Char(' ') => {
                if let Some(n) = node {
                    self.toggle(n);
                }
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if let Some(n) = node {
                    if self.nodes[n].file.is_none() {
                        self.collapsed[n] = false;
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(n) = node {
                    if self.nodes[n].file.is_none() && !self.collapsed[n] {
                        self.collapsed[n] = true;
                    } else if let Some(p) = self.parent(n) {
                        // Jump to the parent folder.
                        if let Some(pos) = rows.iter().position(|&r| r == p) {
                            self.cursor = pos;
                        }
                    }
                }
            }
            KeyCode::Char('a') => self.toggle_all_visible(),
            KeyCode::Char('i') => self.invert_visible(),
            KeyCode::Char('/') => self.filtering = true,
            _ => {}
        }
        PickerEvent::None
    }
}

/// Builds the flat, depth-first list of folders and files. Multi-file torrents get a root
/// folder named after the torrent.
fn build_tree(title: &str, files: &[TorrentFile]) -> Vec<Node> {
    let mut nodes: Vec<Node> = Vec::new();
    let multi = files.iter().filter(|f| !f.is_padding()).count() > 1;
    let base = usize::from(multi);
    if multi {
        nodes.push(Node { depth: 0, name: title.to_string(), file: None, end: 0, size: 0 });
    }
    let mut order: Vec<usize> = (0..files.len()).filter(|&i| !files[i].is_padding()).collect();
    order.sort_by_key(|&i| files[i].path.to_lowercase());
    let mut stack: Vec<String> = Vec::new();
    for idx in order {
        let parts: Vec<&str> = files[idx].path.split('/').filter(|p| !p.is_empty()).collect();
        let Some((last, folders)) = parts.split_last() else { continue };
        let common = stack.iter().zip(folders.iter()).take_while(|(a, b)| a.as_str() == **b).count();
        stack.truncate(common);
        for folder in &folders[common..] {
            stack.push(folder.to_string());
            nodes.push(Node { depth: base + stack.len() - 1, name: folder.to_string(), file: None, end: 0, size: 0 });
        }
        nodes.push(Node { depth: base + stack.len(), name: last.to_string(), file: Some(idx), end: 0, size: files[idx].size });
    }
    let n = nodes.len();
    for i in 0..n {
        let mut end = i + 1;
        while end < n && nodes[end].depth > nodes[i].depth {
            end += 1;
        }
        nodes[i].end = end;
    }
    for i in 0..n {
        if nodes[i].file.is_none() {
            nodes[i].size = (i + 1..nodes[i].end).filter(|&j| nodes[j].file.is_some()).map(|j| nodes[j].size).sum();
        }
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> TorrentFile {
        TorrentFile { path: path.to_string(), size, selected: true }
    }

    fn picker() -> FilePicker {
        let files = vec![file("b.txt", 5), file("sub/x.mkv", 100), file("sub/deep/y.mkv", 50), file("a.nfo", 1)];
        FilePicker::new("Show".into(), files, PickerPurpose::Existing(1))
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn builds_a_tree_with_a_root_folder() {
        let p = picker();
        let names: Vec<(&str, usize)> = p.nodes.iter().map(|n| (n.name.as_str(), n.depth)).collect();
        assert_eq!(names, [("Show", 0), ("a.nfo", 1), ("b.txt", 1), ("sub", 1), ("deep", 2), ("y.mkv", 3), ("x.mkv", 2)]);
        assert_eq!(p.nodes[0].size, 156);
        assert_eq!(p.nodes[3].size, 150);
        assert_eq!(p.nodes[0].end, p.nodes.len());
    }

    #[test]
    fn padding_files_are_hidden_and_not_counted() {
        let files = vec![file("a.bin", 10), file(".pad/1234", 5), file("b.bin", 20)];
        let p = FilePicker::new("T".into(), files, PickerPurpose::Existing(1));
        assert_eq!(p.nodes.len(), 3); // root + 2 files
        assert_eq!(p.shown_count(), 2);
        assert_eq!(p.total_size(), 30);
    }

    #[test]
    fn single_file_torrents_have_no_root_folder() {
        let p = FilePicker::new("x".into(), vec![file("movie.mkv", 9)], PickerPurpose::Existing(1));
        assert_eq!(p.nodes.len(), 1);
        assert_eq!(p.nodes[0].depth, 0);
    }

    #[test]
    fn toggling_a_folder_affects_its_files() {
        let mut p = picker();
        p.cursor = 3; // "sub"
        p.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(p.selected_count(), 2);
        assert_eq!(p.check_state(3), Check::None);
        assert_eq!(p.check_state(0), Check::Some);
        p.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(p.check_state(3), Check::All);
    }

    #[test]
    fn collapsing_hides_rows_and_filter_shows_matches_with_parents() {
        let mut p = picker();
        p.cursor = 3;
        p.handle_key(key(KeyCode::Left));
        assert_eq!(p.visible().len(), 4);
        p.handle_key(key(KeyCode::Char('/')));
        for c in "mkv".chars() {
            p.handle_key(key(KeyCode::Char(c)));
        }
        let shown: Vec<&str> = p.visible().iter().map(|&i| p.nodes[i].name.as_str()).collect();
        assert_eq!(shown, ["Show", "sub", "deep", "y.mkv", "x.mkv"]);
    }

    #[test]
    fn select_all_visible_respects_the_filter() {
        let mut p = picker();
        p.files.iter_mut().for_each(|f| f.selected = false);
        p.filter = "mkv".into();
        p.handle_key(key(KeyCode::Char('a')));
        assert_eq!(p.selected_count(), 2);
        assert_eq!(p.selected_size(), 150);
    }
}
