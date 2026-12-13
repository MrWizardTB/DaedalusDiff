//! Daedalus Diff's window: start screen, two-file view (side by side with
//! word highlights, or unified), folder comparison and three-way merge.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use daedalus_core::diff::{self, RowKind, SideBySide};
use daedalus_core::edition::Dirs;
use daedalus_core::updates::AutoUpdate;
use daedalus_ui::icons::{self, Icon};
use daedalus_ui::widgets::UpdateAction;
use daedalus_ui::{theme, widgets};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Key, KeyboardShortcut, Modifiers, RichText, ScrollArea, Sense, Ui, vec2};

use crate::Launch;
use crate::model::{self, Chunk, Entry, Merge, Resolution, Status};

const ROW_H: f32 = 19.0;

struct FilesView {
    left: PathBuf,
    right: PathBuf,
    old: String,
    new: String,
    sbs: SideBySide,
    unified: bool,
    unified_text: String,
    /// Row to scroll to on the next frame.
    jump: Option<usize>,
    hunk: usize,
}

struct FoldersView {
    left: PathBuf,
    right: PathBuf,
    entries: Vec<Entry>,
    hide_same: bool,
}

struct MergeView {
    local: PathBuf,
    base: PathBuf,
    remote: PathBuf,
    output: PathBuf,
    merge: Merge,
    preview: bool,
    saved: bool,
}

enum View {
    Start,
    Files(Box<FilesView>),
    Folders(FoldersView),
    Merge(Box<MergeView>),
}

/// Diff's settings and cache folders (the update check's stamp and setting).
const DIR_NAME: &str = "daedalus-diff";

pub struct DiffApp {
    /// Automatic updates (daily check at startup, install on click).
    updates: Option<AutoUpdate>,
    view: View,
    /// The folder comparison a file view was opened from.
    back: Option<FoldersView>,
    form: [String; 3],
    message: Option<(String, bool)>,
    exit: Arc<AtomicI32>,
}

fn read_text(p: &Path) -> Result<String, String> {
    let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if model::is_binary(&bytes) {
        return Err(format!("{} is a binary file", p.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", p.display()))
}

impl DiffApp {
    pub fn new(ctx: &egui::Context, launch: Launch, exit: Arc<AtomicI32>) -> Self {
        theme::install(ctx);
        let updates = Dirs::resolve(DIR_NAME, &|k| std::env::var_os(k)).map(|d| {
            let repaint = ctx.clone();
            AutoUpdate::for_app("diff", env!("CARGO_PKG_VERSION"), &d, move || {
                repaint.request_repaint()
            })
        });
        let mut app = Self {
            updates,
            view: View::Start,
            back: None,
            form: Default::default(),
            message: None,
            exit,
        };
        match launch {
            Launch::Compare(a, b) => app.open(a, b),
            Launch::Merge {
                local,
                base,
                remote,
                output,
            } => app.open_merge(local, base, remote, output),
            Launch::Start | Launch::Unified(..) | Launch::Help => {}
        }
        app
    }

    fn report(&mut self, text: impl Into<String>, error: bool) {
        self.message = Some((text.into(), error));
    }

    /// Two files or two folders.
    fn open(&mut self, a: PathBuf, b: PathBuf) {
        if a.is_dir() && b.is_dir() {
            let entries = model::compare_dirs(&a, &b);
            self.view = View::Folders(FoldersView {
                left: a,
                right: b,
                entries,
                hide_same: true,
            });
            self.message = None;
            return;
        }
        // A missing side compares against nothing (added or deleted file).
        let text = |p: &Path| {
            if p.exists() {
                read_text(p)
            } else {
                Ok(String::new())
            }
        };
        match (text(&a), text(&b)) {
            (Ok(old), Ok(new)) => {
                let sbs = diff::side_by_side(&diff::split_keep(&old), &diff::split_keep(&new));
                let unified_text = model::unified(
                    &old,
                    &new,
                    &a.display().to_string(),
                    &b.display().to_string(),
                    3,
                );
                let jump = sbs.hunks.first().map(|h| h.rows.start);
                self.message = Some((
                    if sbs.hunks.is_empty() {
                        "The files are identical".into()
                    } else {
                        format!(
                            "{} changes · +{} −{}",
                            sbs.hunks.len(),
                            sbs.added,
                            sbs.removed
                        )
                    },
                    false,
                ));
                self.view = View::Files(Box::new(FilesView {
                    left: a,
                    right: b,
                    old,
                    new,
                    sbs,
                    unified: false,
                    unified_text,
                    jump,
                    hunk: 0,
                }));
            }
            (Err(e), _) | (_, Err(e)) => self.report(e, true),
        }
    }

    fn open_merge(&mut self, local: PathBuf, base: PathBuf, remote: PathBuf, output: PathBuf) {
        let base_text = if base.exists() {
            read_text(&base)
        } else {
            Ok(String::new())
        };
        match (read_text(&local), base_text, read_text(&remote)) {
            (Ok(l), Ok(b), Ok(r)) => {
                let merge = Merge::new(&b, &l, &r);
                self.message = Some((
                    format!(
                        "{} changes, {} conflicts",
                        merge.hunks().count(),
                        merge.conflicts()
                    ),
                    false,
                ));
                self.view = View::Merge(Box::new(MergeView {
                    local,
                    base,
                    remote,
                    output,
                    merge,
                    preview: false,
                    saved: false,
                }));
            }
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => self.report(e, true),
        }
    }

    fn save_merge(&mut self) {
        let View::Merge(m) = &mut self.view else {
            return;
        };
        let text = m.merge.render();
        let left = m.merge.unresolved();
        match std::fs::write(&m.output, text) {
            Ok(()) => {
                m.saved = true;
                self.exit
                    .store(if left == 0 { 0 } else { 1 }, Ordering::Relaxed);
                let msg = if left == 0 {
                    format!("Saved {}", m.output.display())
                } else {
                    format!(
                        "Saved {} with {left} unresolved conflict(s) marked",
                        m.output.display()
                    )
                };
                self.report(msg, left > 0);
            }
            Err(e) => {
                let msg = format!("{}: {e}", m.output.display());
                self.report(msg, true);
            }
        }
    }
}

// ---- drawing helpers ---------------------------------------------------------------

fn row_bg(kind: RowKind, left: bool) -> Option<Color32> {
    match (kind, left) {
        (RowKind::Same, _) => None,
        (RowKind::Changed, _) => Some(theme::diff_changed()),
        (RowKind::Deleted, true) => Some(theme::diff_deleted()),
        (RowKind::Inserted, false) => Some(theme::diff_added()),
        (RowKind::Deleted, false) | (RowKind::Inserted, true) => Some(theme::bg_card()),
    }
}

/// One line with word ranges painted stronger.
fn line_job(text: &str, marks: &[std::ops::Range<usize>], mark: Color32) -> LayoutJob {
    let text = text.trim_end_matches(['\n', '\r']);
    let font = theme::mono(12.5);
    let plain = TextFormat::simple(font.clone(), theme::text());
    let strong = TextFormat {
        background: mark,
        ..TextFormat::simple(font, theme::text_emphasis())
    };
    let mut job = LayoutJob::default();
    let mut at = 0;
    for r in marks {
        let (s, e) = (r.start.min(text.len()), r.end.min(text.len()));
        if s > at {
            job.append(&text[at..s], 0.0, plain.clone());
        }
        if e > s {
            job.append(&text[s..e], 0.0, strong.clone());
        }
        at = at.max(e);
    }
    if at < text.len() {
        job.append(&text[at..], 0.0, plain);
    }
    job
}

fn header(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (r, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
        icons::paint(ui.painter(), r, Icon::Logo, crate::ACCENT);
        widgets::text(
            ui,
            "Daedalus Diff",
            theme::semibold(15.0),
            theme::text_emphasis(),
        );
        widgets::text(ui, title, theme::ui_font(12.0), theme::text_secondary());
    });
}

impl DiffApp {
    fn start(&mut self, ui: &mut Ui) {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            icons::paint(ui.painter(), r, Icon::Logo, crate::ACCENT);
            widgets::text(
                ui,
                "Daedalus Diff",
                theme::semibold(22.0),
                theme::text_emphasis(),
            );
            widgets::text(
                ui,
                "Compare two files or folders, or merge three versions of a file.",
                theme::ui_font(13.0),
                theme::text_secondary(),
            );
        });
        ui.add_space(20.0);
        let w = (ui.available_width() - 80.0).min(640.0);
        ui.vertical_centered(|ui| {
            ui.set_max_width(w);
            for (i, (label, hint)) in [
                ("Left (or Local for a merge)", "/path/to/old.txt or folder"),
                ("Right (or Remote)", "/path/to/new.txt or folder"),
                (
                    "Base (merge only)",
                    "common ancestor; empty for a two-way compare",
                ),
            ]
            .iter()
            .enumerate()
            {
                widgets::field_label(ui, label);
                if let Some(t) = widgets::text_input(ui, ("start", i), &self.form[i], w, hint, true)
                {
                    self.form[i] = t;
                }
                ui.add_space(6.0);
            }
            ui.horizontal(|ui| {
                let [l, r, b] = self.form.clone().map(|s| PathBuf::from(s.trim()));
                if widgets::button(ui, widgets::ButtonKind::Accent, "Compare").clicked() {
                    self.open(l.clone(), r.clone());
                }
                if widgets::button(ui, widgets::ButtonKind::Secondary, "Merge").clicked() {
                    self.open_merge(l.clone(), b, r, l);
                }
                if widgets::button(ui, widgets::ButtonKind::Secondary, "Swap").clicked() {
                    self.form.swap(0, 1);
                }
            });
        });
    }

    fn files(ui: &mut Ui, v: &mut FilesView, back: bool) -> Option<Nav> {
        let mut nav = None;
        ui.horizontal(|ui| {
            if back && ui.button("← Folders").clicked() {
                nav = Some(Nav::Back);
            }
            let n = v.sbs.hunks.len();
            if ui
                .add_enabled(n > 0, egui::Button::new("↑ Previous"))
                .on_hover_text("Shift+F7")
                .clicked()
                || ui.input_mut(|i| {
                    i.consume_shortcut(&KeyboardShortcut::new(Modifiers::SHIFT, Key::F7))
                })
            {
                v.hunk = v.hunk.checked_sub(1).unwrap_or(n.saturating_sub(1));
                v.jump = v.sbs.hunks.get(v.hunk).map(|h| h.rows.start);
            }
            if ui
                .add_enabled(n > 0, egui::Button::new("↓ Next"))
                .on_hover_text("F7")
                .clicked()
                || ui.input_mut(|i| {
                    i.consume_shortcut(&KeyboardShortcut::new(Modifiers::NONE, Key::F7))
                })
            {
                v.hunk = if n == 0 { 0 } else { (v.hunk + 1) % n };
                v.jump = v.sbs.hunks.get(v.hunk).map(|h| h.rows.start);
            }
            if widgets::checkbox(ui, v.unified, "Unified").clicked() {
                v.unified ^= true;
            }
            if ui
                .button("Copy patch")
                .on_hover_text("The unified diff")
                .clicked()
            {
                ui.ctx().copy_text(v.unified_text.clone());
            }
            if ui.button("Swap sides").clicked() {
                nav = Some(Nav::Open(v.right.clone(), v.left.clone()));
            }
            if ui
                .button("Reload")
                .on_hover_text("Read both files again")
                .clicked()
            {
                nav = Some(Nav::Open(v.left.clone(), v.right.clone()));
            }
        });
        let half = (ui.available_width() - 8.0) / 2.0;
        ui.horizontal(|ui| {
            for p in [&v.left, &v.right] {
                ui.allocate_ui(vec2(half, 18.0), |ui| {
                    widgets::text(
                        ui,
                        p.display().to_string(),
                        theme::mono(11.5),
                        theme::text_dim(),
                    );
                });
            }
        });
        widgets::hairline(ui);
        if v.unified {
            ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if v.unified_text.is_empty() {
                        widgets::text(
                            ui,
                            "No differences.",
                            theme::ui_font(13.0),
                            theme::text_dim(),
                        );
                    }
                    for line in v.unified_text.lines() {
                        let color = match line.as_bytes().first() {
                            Some(b'+') => theme::success(),
                            Some(b'-') => theme::error(),
                            Some(b'@') => theme::info(),
                            _ => theme::text(),
                        };
                        ui.label(RichText::new(line).font(theme::mono(12.5)).color(color));
                    }
                });
            return nav;
        }
        let old = diff::split_keep(&v.old);
        let new = diff::split_keep(&v.new);
        let mut area = ScrollArea::both().auto_shrink([false, false]);
        if let Some(r) = v.jump.take() {
            area = area.vertical_scroll_offset((r as f32 - 4.0).max(0.0) * ROW_H);
        }
        let gutter = 44.0;
        area.show_rows(ui, ROW_H, v.sbs.rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in &v.sbs.rows[range] {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(half * 2.0 + 8.0, ROW_H), Sense::hover());
                let (lw, rw) = match row.kind {
                    RowKind::Changed => {
                        let (a, b) = (
                            row.old.map_or("", |i| old[i]),
                            row.new.map_or("", |i| new[i]),
                        );
                        model::word_diff(a, b)
                    }
                    _ => (Vec::new(), Vec::new()),
                };
                for (side, (line, marks)) in
                    [(row.old, &lw), (row.new, &rw)].into_iter().enumerate()
                {
                    let left = side == 0;
                    let x0 = rect.left() + if left { 0.0 } else { half + 8.0 };
                    let cell =
                        egui::Rect::from_min_size(egui::pos2(x0, rect.top()), vec2(half, ROW_H));
                    if let Some(bg) = row_bg(row.kind, left) {
                        ui.painter().rect_filled(cell, 0.0, bg);
                    }
                    let Some(n) = line else { continue };
                    ui.painter().text(
                        egui::pos2(x0 + gutter - 8.0, cell.center().y),
                        egui::Align2::RIGHT_CENTER,
                        (n + 1).to_string(),
                        theme::mono(11.0),
                        theme::gutter_text(),
                    );
                    let text = if left { old[n] } else { new[n] };
                    let mark = if left {
                        theme::diff_deleted().gamma_multiply(2.2)
                    } else {
                        theme::diff_added().gamma_multiply(2.2)
                    };
                    let galley = ui.painter().layout_job(line_job(text, marks, mark));
                    ui.painter().with_clip_rect(cell).galley(
                        egui::pos2(x0 + gutter, cell.top() + 2.0),
                        galley,
                        theme::text(),
                    );
                }
            }
        });
        nav
    }

    fn folders(ui: &mut Ui, v: &mut FoldersView) -> Option<Nav> {
        let mut nav = None;
        let counts = [
            Status::Changed,
            Status::OnlyLeft,
            Status::OnlyRight,
            Status::Same,
        ]
        .map(|s| v.entries.iter().filter(|e| e.status == s).count());
        let count = |s: Status| counts[s as usize];
        ui.horizontal(|ui| {
            widgets::text(
                ui,
                format!(
                    "{} changed · {} only left · {} only right · {} same",
                    count(Status::Changed),
                    count(Status::OnlyLeft),
                    count(Status::OnlyRight),
                    count(Status::Same)
                ),
                theme::ui_font(12.0),
                theme::text_secondary(),
            );
            if widgets::checkbox(ui, v.hide_same, "Hide identical").clicked() {
                v.hide_same ^= true;
            }
            if ui.button("Rescan").clicked() {
                v.entries = model::compare_dirs(&v.left, &v.right);
            }
        });
        ui.horizontal(|ui| {
            widgets::text(
                ui,
                v.left.display().to_string(),
                theme::mono(11.5),
                theme::text_dim(),
            );
            widgets::text(ui, "↔", theme::ui_font(12.0), theme::text_dim());
            widgets::text(
                ui,
                v.right.display().to_string(),
                theme::mono(11.5),
                theme::text_dim(),
            );
        });
        widgets::hairline(ui);
        let rows: Vec<&Entry> = v
            .entries
            .iter()
            .filter(|e| !(v.hide_same && e.status == Status::Same))
            .collect();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 24.0, rows.len(), |ui, range| {
                for e in &rows[range] {
                    let color = match e.status {
                        Status::Changed => theme::warning(),
                        Status::OnlyLeft => theme::error(),
                        Status::OnlyRight => theme::success(),
                        Status::Same => theme::text_dim(),
                    };
                    let resp = ui
                        .horizontal(|ui| {
                            ui.allocate_ui(vec2(90.0, 22.0), |ui| {
                                widgets::text(ui, e.status.label(), theme::ui_font(12.0), color);
                            });
                            let label = if e.binary {
                                format!("{}  (binary)", e.rel)
                            } else {
                                e.rel.clone()
                            };
                            ui.add(
                                egui::Button::new(
                                    RichText::new(label)
                                        .font(theme::mono(12.5))
                                        .color(theme::text()),
                                )
                                .frame(false),
                            )
                        })
                        .inner
                        .on_hover_text("Open the file diff");
                    if resp.clicked() && !e.binary {
                        nav = Some(Nav::Open(v.left.join(&e.rel), v.right.join(&e.rel)));
                    }
                }
            });
        nav
    }

    fn merge_view(ui: &mut Ui, m: &mut MergeView) -> bool {
        let mut save = ui
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S)));
        ui.horizontal(|ui| {
            let left = m.merge.unresolved();
            widgets::text(
                ui,
                if left == 0 {
                    "All conflicts resolved".to_owned()
                } else {
                    format!("{left} unresolved conflict(s)")
                },
                theme::semibold(12.0),
                if left == 0 {
                    theme::success()
                } else {
                    theme::warning()
                },
            );
            if widgets::checkbox(ui, m.preview, "Show result").clicked() {
                m.preview ^= true;
            }
            save |= widgets::button(ui, widgets::ButtonKind::Accent, "Save (Ctrl+S)").clicked();
            widgets::text(
                ui,
                format!("→ {}", m.output.display()),
                theme::mono(11.5),
                theme::text_dim(),
            );
            if m.saved {
                widgets::text(ui, "saved", theme::ui_font(12.0), theme::success());
            }
        });
        ui.horizontal(|ui| {
            for (l, p) in [
                ("Local", &m.local),
                ("Base", &m.base),
                ("Remote", &m.remote),
            ] {
                widgets::text(
                    ui,
                    format!("{l}: {}", p.display()),
                    theme::mono(11.0),
                    theme::text_dim(),
                );
            }
        });
        widgets::hairline(ui);
        if m.preview {
            ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let text = m.merge.render();
                    for line in text.lines() {
                        let c = if line.starts_with("<<<<<<<")
                            || line.starts_with(">>>>>>>")
                            || line.starts_with("=======")
                            || line.starts_with("|||||||")
                        {
                            theme::warning()
                        } else {
                            theme::text()
                        };
                        ui.label(RichText::new(line).font(theme::mono(12.5)).color(c));
                    }
                });
            return save;
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let col = (ui.available_width() - 24.0) / 3.0;
                let mut changes = Vec::new();
                for (i, c) in m.merge.chunks.iter().enumerate() {
                    match c {
                        Chunk::Stable(lines) => {
                            let show: Vec<&String> = if lines.len() > 6 {
                                lines
                                    .iter()
                                    .take(3)
                                    .chain(lines.iter().skip(lines.len() - 3))
                                    .collect()
                            } else {
                                lines.iter().collect()
                            };
                            for (k, l) in show.iter().enumerate() {
                                if lines.len() > 6 && k == 3 {
                                    widgets::text(
                                        ui,
                                        format!("    … {} unchanged lines", lines.len() - 6),
                                        theme::ui_font(11.0),
                                        theme::text_dim(),
                                    );
                                }
                                ui.label(
                                    RichText::new(l.trim_end_matches('\n'))
                                        .font(theme::mono(12.0))
                                        .color(theme::text_dim()),
                                );
                            }
                        }
                        Chunk::Hunk { base, left, right } => {
                            let conflict = c.is_conflict();
                            let choice = m.merge.choices[i];
                            let frame_color = match (conflict, choice) {
                                (true, None) => theme::error(),
                                (true, Some(_)) => theme::success(),
                                _ => theme::border(),
                            };
                            egui::Frame::new()
                                .stroke(egui::Stroke::new(1.0, frame_color))
                                .corner_radius(4)
                                .inner_margin(6)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        widgets::text(
                                            ui,
                                            if conflict { "Conflict" } else { "Change" },
                                            theme::semibold(12.0),
                                            frame_color,
                                        );
                                        for (label, r) in [
                                            ("Accept Local", Resolution::Left),
                                            ("Accept Remote", Resolution::Right),
                                            ("Both", Resolution::Both),
                                            ("Base", Resolution::Base),
                                        ] {
                                            if ui
                                                .add(
                                                    egui::Button::new(label)
                                                        .selected(choice == Some(r)),
                                                )
                                                .clicked()
                                            {
                                                changes.push((i, Some(r)));
                                            }
                                        }
                                        if conflict
                                            && choice.is_some()
                                            && ui.button("Unresolve").clicked()
                                        {
                                            changes.push((i, None));
                                        }
                                    });
                                    ui.horizontal_top(|ui| {
                                        for (title, lines, bg) in [
                                            ("Local", left, theme::diff_changed()),
                                            ("Base", base, theme::bg_card()),
                                            ("Remote", right, theme::diff_added()),
                                        ] {
                                            ui.allocate_ui(vec2(col, 0.0), |ui| {
                                                ui.set_width(col);
                                                widgets::text(
                                                    ui,
                                                    title,
                                                    theme::ui_font(11.0),
                                                    theme::text_dim(),
                                                );
                                                egui::Frame::new().fill(bg).inner_margin(4).show(
                                                    ui,
                                                    |ui| {
                                                        ui.set_width(col - 8.0);
                                                        if lines.is_empty() {
                                                            widgets::text(
                                                                ui,
                                                                "(nothing)",
                                                                theme::ui_font(11.0),
                                                                theme::text_dim(),
                                                            );
                                                        }
                                                        for l in lines {
                                                            ui.label(
                                                                RichText::new(
                                                                    l.trim_end_matches('\n'),
                                                                )
                                                                .font(theme::mono(12.0))
                                                                .color(theme::text()),
                                                            );
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                }
                for (i, r) in changes {
                    m.merge.choose(i, r);
                    m.saved = false;
                }
            });
        save
    }
}

enum Nav {
    Open(PathBuf, PathBuf),
    Back,
}

impl eframe::App for DiffApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let frame = egui::Frame::new()
            .fill(theme::bg_editor())
            .inner_margin(egui::Margin::symmetric(14, 10));
        let title = match &self.view {
            View::Start => String::new(),
            View::Files(v) => format!(
                "{} ↔ {}",
                v.left.file_name().unwrap_or_default().to_string_lossy(),
                v.right.file_name().unwrap_or_default().to_string_lossy()
            ),
            View::Folders(_) => "Folder comparison".into(),
            View::Merge(m) => format!(
                "Merge {}",
                m.output.file_name().unwrap_or_default().to_string_lossy()
            ),
        };
        egui::Panel::top("diff_header")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_bar())
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    header(ui, &title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(up) = &mut self.updates {
                            ui.menu_button("⋯", |ui| {
                                if ui.button("Check for Updates…").clicked() {
                                    up.check_now();
                                    ui.close();
                                }
                                let mut auto = up.auto();
                                if ui
                                    .checkbox(&mut auto, "Check for updates at startup")
                                    .changed()
                                {
                                    up.set_auto(auto);
                                }
                            });
                        }
                        if !matches!(self.view, View::Start)
                            && ui.button("New comparison").clicked()
                        {
                            self.view = View::Start;
                            self.back = None;
                            self.message = None;
                        }
                    });
                });
            });
        if let Some(up) = &mut self.updates {
            up.poll();
            if up.should_show() {
                let mut action = None;
                egui::Panel::top("diff_update").show(ui, |ui| {
                    action = widgets::update_bar(ui, up.state());
                });
                match action {
                    Some(UpdateAction::Install) => up.install(),
                    Some(UpdateAction::Dismiss) => up.dismiss(),
                    Some(UpdateAction::Restart) => match up.restart() {
                        Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.message = Some((e, true)),
                    },
                    None => {}
                }
            }
        }
        if let Some((m, err)) = &self.message {
            let (m, err) = (m.clone(), *err);
            egui::Panel::bottom("diff_status")
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg_bar())
                        .inner_margin(egui::Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| {
                    widgets::text(
                        ui,
                        m,
                        theme::ui_font(12.0),
                        if err {
                            theme::error()
                        } else {
                            theme::text_secondary()
                        },
                    );
                });
        }
        let mut nav = None;
        let mut save = false;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let back = self.back.is_some();
            match &mut self.view {
                View::Start => {}
                View::Files(v) => nav = Self::files(ui, v, back),
                View::Folders(v) => nav = Self::folders(ui, v),
                View::Merge(m) => save = Self::merge_view(ui, m),
            }
            if matches!(self.view, View::Start) {
                self.start(ui);
            }
        });
        if save {
            self.save_merge();
        }
        match nav {
            Some(Nav::Open(a, b)) => {
                if let View::Folders(_) = self.view
                    && let View::Folders(f) = std::mem::replace(&mut self.view, View::Start)
                {
                    self.back = Some(f);
                }
                self.open(a, b);
            }
            Some(Nav::Back) => {
                if let Some(f) = self.back.take() {
                    self.view = View::Folders(f);
                    self.message = None;
                }
            }
            None => {}
        }
    }
}
