use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;

const MAX_SCAN_DEPTH: usize = 6;
const MAX_SCAN_NODES: usize = 800;

/// Hierarchical directory or file node inside the project sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectDirNode {
    path: PathBuf,
    rel_path: PathBuf,
    name: String,
    contains_tex_sources: bool,
    total_files: usize,
    files: Vec<PathBuf>,
    subdirs: Vec<ProjectDirNode>,
}

/// Collapsible multi-file project sidebar (`Ctrl+\`) with directory expanders and root `.tex` badge.
#[derive(Clone)]
pub struct ProjectSidebar {
    root: gtk4::Box,
    folder_label: gtk4::Label,
    tree_box: gtk4::Box,
    project_dir: Rc<RefCell<Option<PathBuf>>>,
    root_tex: Rc<RefCell<Option<PathBuf>>>,
    active_file: Rc<RefCell<Option<PathBuf>>>,
    expanded_dirs: Rc<RefCell<HashMap<PathBuf, bool>>>,
    on_open_file: Rc<dyn Fn(PathBuf) + 'static>,
}

impl ProjectSidebar {
    /// Creates a new project file sidebar (hidden via `widget().set_visible(false)` initially).
    pub fn new<FOpen, FOpenFolder, FSetRoot>(
        on_open_file: FOpen,
        on_open_folder: FOpenFolder,
        on_set_root: FSetRoot,
    ) -> Self
    where
        FOpen: Fn(PathBuf) + 'static,
        FOpenFolder: Fn() + 'static,
        FSetRoot: Fn(PathBuf) + 'static,
    {
        let folder_label = gtk4::Label::builder()
            .label("No Project Folder")
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .hexpand(true)
            .css_classes(["heading"])
            .build();

        let open_folder_btn = gtk4::Button::from_icon_name("folder-open-symbolic");
        open_folder_btn.set_tooltip_text(Some("Open Project Folder..."));

        let set_root_btn = gtk4::Button::from_icon_name("emblem-default-symbolic");
        set_root_btn.set_tooltip_text(Some("Set active .tex file as Main Root"));

        let header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .margin_start(8)
            .margin_end(6)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        header.append(&folder_label);
        header.append(&set_root_btn);
        header.append(&open_folder_btn);

        let tree_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .margin_top(4)
            .margin_bottom(8)
            .build();

        let scrolled = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .child(&tree_box)
            .build();

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .width_request(200)
            .vexpand(true)
            .visible(false)
            .build();
        root.append(&header);
        root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        root.append(&scrolled);

        let project_dir: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
        let root_tex: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
        let active_file: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
        let expanded_dirs: Rc<RefCell<HashMap<PathBuf, bool>>> =
            Rc::new(RefCell::new(HashMap::new()));

        open_folder_btn.connect_clicked(move |_| {
            on_open_folder();
        });

        let set_root_cb = Rc::new(on_set_root);
        let active_ref = Rc::clone(&active_file);
        set_root_btn.connect_clicked(move |_| {
            let candidate = { active_ref.borrow().clone().filter(|path| is_tex_file(path)) };
            if let Some(tex_path) = candidate {
                set_root_cb(tex_path);
            }
        });

        Self {
            root,
            folder_label,
            tree_box,
            project_dir,
            root_tex,
            active_file,
            expanded_dirs,
            on_open_file: Rc::new(on_open_file),
        }
    }

    /// Returns the root GTK widget placed as `outer_paned`'s start child.
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Moves keyboard focus into the sidebar tree.
    pub fn focus(&self) {
        if let Some(first) = self.tree_box.first_child() {
            first.grab_focus();
        } else {
            self.root.grab_focus();
        }
    }

    /// Scans `dir` and updates the collapsible tree with the current `root_tex` and `active_file` badges.
    pub fn set_project(
        &self,
        dir: Option<&Path>,
        root_tex: Option<&Path>,
        active_file: Option<&Path>,
    ) {
        let dir_changed = { *self.project_dir.borrow() != dir.map(Path::to_path_buf) };
        {
            *self.project_dir.borrow_mut() = dir.map(Path::to_path_buf);
            *self.root_tex.borrow_mut() = root_tex.map(Path::to_path_buf);
            *self.active_file.borrow_mut() = active_file.map(Path::to_path_buf);
            if dir_changed {
                self.expanded_dirs.borrow_mut().clear();
            }
        }
        self.refresh();
    }

    /// Rebuilds the collapsible sidebar tree from disk, preserving directory expand states.
    pub fn refresh(&self) {
        while let Some(child) = self.tree_box.first_child() {
            self.tree_box.remove(&child);
        }

        let (dir_opt, root_tex, active_file) = {
            (
                self.project_dir.borrow().clone(),
                self.root_tex.borrow().clone(),
                self.active_file.borrow().clone(),
            )
        };

        let Some(dir) = dir_opt else {
            self.folder_label.set_label("No Project Folder");
            self.folder_label.set_tooltip_text(None);
            return;
        };

        let folder_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Project");
        self.folder_label.set_label(folder_name);
        self.folder_label
            .set_tooltip_text(Some(&dir.to_string_lossy()));

        if let Some(tree) = scan_project_tree(&dir, root_tex.as_deref()) {
            self.populate_dir_contents(
                &self.tree_box,
                &tree,
                0,
                root_tex.as_deref(),
                active_file.as_deref(),
            );
        }
    }

    fn populate_dir_contents(
        &self,
        parent_box: &gtk4::Box,
        node: &ProjectDirNode,
        depth: usize,
        root_tex: Option<&Path>,
        active_file: Option<&Path>,
    ) {
        // Render files first at each directory level so root `.tex`/`.bib` stay at the top.
        for file_path in &node.files {
            let is_root = root_tex == Some(file_path.as_path());
            let is_active = active_file == Some(file_path.as_path());
            let row_btn = self.build_file_button(file_path, depth, is_root, is_active);
            parent_box.append(&row_btn);
        }

        for subdir in &node.subdirs {
            let expander = self.build_dir_expander(subdir, depth, root_tex, active_file);
            parent_box.append(&expander);
        }
    }

    fn build_file_button(
        &self,
        file_path: &Path,
        depth: usize,
        is_root: bool,
        is_active: bool,
    ) -> gtk4::Button {
        let icon_name = if is_tex_file(file_path) {
            "text-x-generic-symbolic"
        } else {
            "document-properties-symbolic"
        };
        let icon = gtk4::Image::from_icon_name(icon_name);

        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?");

        let label = gtk4::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        if is_active {
            label.add_css_class("heading");
        }

        let indent = i32::try_from(depth).unwrap_or(0) * 12 + 4;
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .margin_start(indent)
            .margin_end(4)
            .build();
        row_box.append(&icon);
        row_box.append(&label);

        if is_root {
            let badge = gtk4::Label::builder()
                .label("ROOT")
                .css_classes(["caption", "accent"])
                .build();
            row_box.append(&badge);
        }

        let button = gtk4::Button::builder()
            .child(&row_box)
            .css_classes(["flat"])
            .tooltip_text(file_path.to_string_lossy())
            .build();
        if is_active {
            button.add_css_class("accent");
        }

        let open_cb = Rc::clone(&self.on_open_file);
        let path_owned = file_path.to_path_buf();
        button.connect_clicked(move |_| {
            open_cb(path_owned.clone());
        });

        button
    }

    fn build_dir_expander(
        &self,
        subdir: &ProjectDirNode,
        depth: usize,
        root_tex: Option<&Path>,
        active_file: Option<&Path>,
    ) -> gtk4::Expander {
        let expanded = {
            let map = self.expanded_dirs.borrow();
            map.get(&subdir.rel_path)
                .copied()
                .unwrap_or(subdir.contains_tex_sources)
        };

        let header_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let folder_icon = gtk4::Image::from_icon_name("folder-symbolic");
        let name_label = gtk4::Label::builder()
            .label(format!("{} ({})", subdir.name, subdir.total_files))
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        if !subdir.contains_tex_sources {
            name_label.add_css_class("dim-label");
        }
        header_box.append(&folder_icon);
        header_box.append(&name_label);

        let child_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .build();

        self.populate_dir_contents(&child_box, subdir, depth + 1, root_tex, active_file);

        let indent = i32::try_from(depth).unwrap_or(0) * 12 + 4;
        let expander = gtk4::Expander::builder()
            .label_widget(&header_box)
            .child(&child_box)
            .expanded(expanded)
            .margin_start(indent)
            .build();

        let expanded_map = Rc::clone(&self.expanded_dirs);
        let rel_path = subdir.rel_path.clone();
        expander.connect_expanded_notify(move |exp| {
            expanded_map
                .borrow_mut()
                .insert(rel_path.clone(), exp.is_expanded());
        });

        expander
    }
}

fn scan_project_tree(root_dir: &Path, root_tex: Option<&Path>) -> Option<ProjectDirNode> {
    let mut visited = 0usize;
    scan_dir_node(root_dir, root_dir, 0, root_tex, &mut visited)
}

fn scan_dir_node(
    base_dir: &Path,
    dir: &Path,
    depth: usize,
    root_tex: Option<&Path>,
    visited: &mut usize,
) -> Option<ProjectDirNode> {
    if depth >= MAX_SCAN_DEPTH || *visited >= MAX_SCAN_NODES {
        return None;
    }

    let read_dir = std::fs::read_dir(dir).ok()?;
    let mut raw_dirs = Vec::new();
    let mut files = Vec::new();

    for item in read_dir.flatten() {
        if *visited >= MAX_SCAN_NODES {
            break;
        }
        let path = item.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || matches!(name, "target" | "node_modules") {
            continue;
        }
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            raw_dirs.push(path);
        } else if file_type.is_file() && is_visible_project_file(&path) {
            *visited += 1;
            files.push(path);
        }
    }

    // Prioritize root_tex first, then TeX/Bib/Cls/Sty sources, then asset files alphabetically.
    files.sort_by_key(|p| {
        let is_root_rank = if root_tex == Some(p.as_path()) {
            0u8
        } else if is_editable_source_file(p) {
            1u8
        } else {
            2u8
        };
        let lower_name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        (is_root_rank, lower_name)
    });

    let mut subdirs = Vec::new();
    for subdir_path in raw_dirs {
        if let Some(sub_node) = scan_dir_node(base_dir, &subdir_path, depth + 1, root_tex, visited)
            && sub_node.total_files > 0
        {
            subdirs.push(sub_node);
        }
    }

    // Put TeX-containing folders (e.g. chapters/) above asset-only folders (e.g. assets/).
    subdirs.sort_by_key(|d| (!d.contains_tex_sources, d.name.to_ascii_lowercase()));

    let has_direct_tex = files.iter().any(|f| is_editable_source_file(f));
    let has_sub_tex = subdirs.iter().any(|d| d.contains_tex_sources);
    let contains_tex_sources = has_direct_tex || has_sub_tex;
    let total_files = files.len() + subdirs.iter().map(|d| d.total_files).sum::<usize>();

    let rel_path = dir.strip_prefix(base_dir).unwrap_or(dir).to_path_buf();
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("Project"));

    Some(ProjectDirNode {
        path: dir.to_path_buf(),
        rel_path,
        name,
        contains_tex_sources,
        total_files,
        files,
        subdirs,
    })
}

/// Returns `true` for editable LaTeX/bibliography source files that can be opened in `EditorPane`.
pub fn is_editable_source_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "tex" | "bib" | "cls" | "sty" | "txt" | "md"
    )
}

fn is_tex_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
}

fn is_visible_project_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "tex" | "bib" | "cls" | "sty" | "png" | "jpg" | "jpeg" | "pdf" | "svg" | "eps" | "csv"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_tex_sources_above_collapsed_asset_folders_and_ignores_build_git() {
        let unique = format!(
            "texide_sidebar_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join(".build")).expect("mkdir .build");
        std::fs::create_dir_all(root.join(".git")).expect("mkdir .git");
        std::fs::create_dir_all(root.join("assets")).expect("mkdir assets");
        std::fs::create_dir_all(root.join("chapters")).expect("mkdir chapters");

        let main_tex = root.join("main.tex");
        std::fs::write(&main_tex, "").expect("write main.tex");
        std::fs::write(root.join("preamble.tex"), "").expect("write preamble.tex");
        std::fs::write(root.join("chapters/bab1.tex"), "").expect("write bab1.tex");
        std::fs::write(root.join(".build/main.pdf"), "").expect("write .build/main.pdf");
        std::fs::write(root.join(".git/HEAD"), "").expect("write .git/HEAD");
        for i in 0..10 {
            std::fs::write(root.join(format!("assets/fig_{i}.png")), "").expect("write png");
        }

        let tree = scan_project_tree(&root, Some(&main_tex)).expect("scan tree");
        assert_eq!(tree.files.len(), 2);
        assert_eq!(tree.files[0], main_tex);
        assert_eq!(tree.subdirs.len(), 2);

        // `chapters/` (contains .tex) comes first and defaults to expanded.
        assert_eq!(tree.subdirs[0].name, "chapters");
        assert!(tree.subdirs[0].contains_tex_sources);

        // `assets/` (images only) comes after and defaults to collapsed.
        assert_eq!(tree.subdirs[1].name, "assets");
        assert!(!tree.subdirs[1].contains_tex_sources);
        assert_eq!(tree.subdirs[1].total_files, 10);

        let _ = std::fs::remove_dir_all(&root);
    }
}
