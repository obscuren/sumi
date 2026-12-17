#![allow(non_snake_case)]
pub mod editor;
mod surface;
mod workspace;

use kami::{Environment, Schema, Shortcut, Spec, document::Decision, prelude::*};
use std::{cell::RefCell, rc::Rc};
use sumi::document::private::PrivateEntry;
use sumi_proto::screen::mods;
use surface::Surface;
use workspace::{OPEN_PAGE, Panel, VIEW, Workspace};

#[derive(Clone)]
struct Ui {
    views: kami::WindowRequest,
    model: Rc<RefCell<Workspace>>,
    surface: Rc<RefCell<Surface>>,
    epoch: State<u64>,
    term: State<String>,
    replace: State<String>,
    name: State<String>,
    folder_name: State<String>,
    selected: State<Vec<u64>>,
}
impl Ui {
    fn new() -> Self {
        Self {
            views: Default::default(),
            model: Rc::new(RefCell::new(Workspace::start())),
            surface: Default::default(),
            epoch: State::new(0),
            term: State::new(String::new()),
            replace: State::new(String::new()),
            name: State::new(String::new()),
            folder_name: State::new(String::new()),
            selected: State::new(vec![]),
        }
    }
    fn export(&self) -> Option<kami::Export> {
        let mut w = self.model.borrow_mut();
        let Panel::Save(id, None) = w.panel else {
            return None;
        };
        let name = self.name.get();
        let model = w.docs.model(id)?;
        if model.read_only()
            || name.starts_with('.')
            || !sumi_proto::app::consent::picker::label(&name)
        {
            w.status = "Use a short, visible ASCII filename and at most 96 KiB".into();
            self.changed();
            return None;
        }
        let bytes = model.text().as_bytes().to_vec();
        let ui = self.clone();
        let revision = model.revision();
        let picker = w.picker_generation.clone();
        w.status = "Awaiting desktop approval".into();
        self.changed();
        Some(kami::Export {
            name: name.clone(),
            bytes,
            completed: Box::new(move |ok| {
                let mut w = ui.model.borrow_mut();
                if !Rc::ptr_eq(&picker, &w.picker_generation)
                    || w.panel != Panel::Save(id, None)
                    || w.docs.model(id).is_none_or(|b| b.revision() != revision)
                {
                    return;
                }
                if ok {
                    if ui.name.get() == name {
                        w.panel = Panel::None;
                    }
                    w.status = format!("Copy saved in ~/documents/{name}");
                } else {
                    w.status = "Copy unconfirmed. Check ~/documents before retrying".into();
                }
                ui.changed();
            }),
        })
    }
    fn receive(&self, selected: sumi::document::selected::Selected) -> sumi::document::Result<()> {
        let mut w = self.model.borrow_mut();
        let result = w.selected(selected);
        if let Err(e) = result {
            w.report(e);
        }
        self.changed();
        result
    }
    fn changed(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
    }
    fn update(&self, f: impl FnOnce(&mut Workspace) -> sumi::document::Result<()>) {
        let mut w = self.model.borrow_mut();
        let old_panel = w.panel;
        let old_folder = w.folder.clone();
        let old_page = w.page;
        let old_base = w.row_base;
        if let Err(e) = f(&mut w) {
            w.report(e);
        }
        if w.panel == Panel::Open
            && (old_panel != w.panel || old_folder != w.folder || old_page != w.page)
        {
            self.selected
                .set(w.open_rows().next().map(|(id, _)| id).into_iter().collect());
        } else if old_base != w.row_base {
            self.selected.set(vec![]);
        }
        if old_panel != w.panel || old_folder != w.folder {
            self.folder_name.set(String::new());
        }
        if old_panel != w.panel && matches!(w.panel, Panel::Save(..)) {
            self.name.set(String::new());
        }
        self.changed();
    }
    fn button(
        &self,
        label: impl Into<String>,
        action: impl Fn(&mut Workspace) -> sumi::document::Result<()> + 'static,
    ) -> View {
        let ui = self.clone();
        Button::new(label, move || ui.update(&action))
    }
    fn field(
        &self,
        binding: Binding<String>,
        label: &str,
        focus: bool,
        enter: impl Fn(&mut Workspace) -> sumi::document::Result<()> + 'static,
    ) -> View {
        let ui = self.clone();
        TextEditor::new(binding)
            .label(label)
            .grow(1)
            .autofocus(focus)
            .on_key(move |key, _, repeat| {
                match key {
                    0x28 if !repeat => ui.update(&enter),
                    0x29 => ui.update(Workspace::dismiss),
                    _ => return false,
                }
                true
            })
    }
    fn file_tree(&self, w: &Workspace) -> View {
        let items: Vec<_> = w
            .open_rows()
            .map(|(id, entry)| {
                (
                    id,
                    match entry {
                        PrivateEntry::Folder(name) => format!("{name}/"),
                        PrivateEntry::File(name) => name.clone(),
                    },
                )
            })
            .collect();
        let ids: Vec<_> = items.iter().map(|&(id, _)| id).collect();
        let selection = self.selected.clone();
        let all = selection.clone();
        let page_ids = ids.clone();
        let ui = self.clone();
        let mut tree = FileTree::new(items, selection.binding())
            .label("Private files")
            .autofocus(true)
            .grow(0)
            .key(69)
            .on_command(
                Command::SelectAll,
                |_| true,
                move |_| all.set(page_ids.clone()),
            )
            .on_key(move |key, m, repeat| {
                match key {
                    0x51 | 0x52 => {
                        // First is the keyboard target, last is the fixed range anchor.
                        let old = selection.get();
                        let index =
                            |k: Option<&u64>| ids.iter().position(|id| Some(id) == k).unwrap_or(0);
                        let lead = index(old.first());
                        let next = if old.is_empty() {
                            0
                        } else if key == 0x51 {
                            (lead + 1).min(ids.len() - 1)
                        } else {
                            lead.saturating_sub(1)
                        };
                        let anchor = if m & mods::SHIFT != 0 {
                            index(old.last())
                        } else {
                            next
                        };
                        let mut range = ids[next.min(anchor)..=next.max(anchor)].to_vec();
                        if next > anchor {
                            range.reverse();
                        }
                        selection.set(range);
                    }
                    0x28 if !repeat => ui.open_selected(&ids),
                    0x29 if !repeat => ui.update(Workspace::dismiss),
                    _ => return false,
                }
                true
            });
        for command in [
            Command::Open,
            Command::Custom("kami.copy-path".into()),
            Command::Copy,
        ] {
            let open = command == Command::Open;
            let multiple = command == Command::Copy;
            let check = self.clone();
            let invoke = self.clone();
            tree = tree.on_command(
                command,
                move |item| {
                    item.is_some_and(|key| {
                        check.selected.get().contains(&key)
                            && check.model.borrow().row_enabled(key, open)
                    })
                },
                move |item| {
                    let keys = if multiple {
                        invoke.selected.get()
                    } else {
                        item.into_iter().collect()
                    };
                    invoke.update(|w| w.act_on_rows(&keys, open));
                },
            );
        }
        // Editing shortcuts must not fall through to the document behind the list.
        for command in [Command::Cut, Command::Paste, Command::Undo, Command::Redo] {
            tree = tree.on_command(command, |_| false, |_| {});
        }
        tree
    }
    fn open_selected(&self, ids: &[u64]) {
        if let Some(key) = self.selected.get().first().filter(|key| ids.contains(key)) {
            self.update(|w| w.act_on_rows(&[*key], true));
        }
    }
    fn browser(&self, w: &Workspace, rows: &mut Vec<View>) {
        let page_size = if w.panel == Panel::Open { OPEN_PAGE } else { 3 };
        let mut header = vec![];
        if let Some(parent) = w.folder.parent() {
            header.push(self.button("Up", move |w| w.browse(parent.clone())).key(61));
        }
        let path = w.folder.path();
        let label = if path.is_empty() {
            "App storage".to_owned()
        } else {
            use unicode_segmentation::UnicodeSegmentation;
            match path.grapheme_indices(true).rev().nth(27) {
                Some((i, _)) => format!("…{}", &path[i..]),
                None => format!("/{path}"),
            }
        };
        header.push(Text::new(label));
        let folder = w.folder.clone();
        let panel = w.panel;
        let name = self.folder_name.clone();
        let create = move |w: &mut Workspace| {
            if w.panel != panel || w.folder != folder {
                return Ok(());
            }
            w.create_folder(&name.get())
        };
        header.push(
            self.field(
                self.folder_name.binding(),
                "New folder name",
                false,
                create.clone(),
            )
            .key(62),
        );
        header.push(self.button("Create folder", create).key(63));
        rows.push(Row::new(header).grow(0).key(6));

        let mut entries = vec![];
        let page = w.page;
        if page > 0 {
            entries.push(self.button("Prev", move |w| {
                w.page = page - 1;
                Ok(())
            }));
        }
        if panel == Panel::Open && w.open_rows().next().is_some() {
            rows.push(self.file_tree(w));
            let ui = self.clone();
            let ids: Vec<_> = w.open_rows().map(|(id, _)| id).collect();
            let targets = ids.clone();
            entries.push(Button::new("Open selected", move || ui.open_selected(&targets)).key(70));
            let selected = self.selected.clone();
            entries.push(Button::new("Select page", move || {
                selected.set(ids.clone())
            }));
        } else {
            for (index, entry) in w
                .files
                .iter()
                .skip(page_size * page)
                .take(page_size)
                .enumerate()
            {
                let label = match entry {
                    PrivateEntry::Folder(name) => format!("{}/", short(name, 14)),
                    PrivateEntry::File(name) => short(name, 14),
                };
                let entry = entry.clone();
                let folder = w.folder.clone();
                entries.push(
                    self.button(label, move |w| {
                        if w.folder != folder || w.panel != panel || w.page != page {
                            return Ok(());
                        }
                        w.choose_entry(&entry)
                    })
                    .key(70 + index as u64),
                );
            }
        }
        if w.files.len() > page_size * (page + 1) {
            entries.push(self.button("More", move |w| {
                w.page = page + 1;
                Ok(())
            }));
        }
        if panel == Panel::Open {
            if w.files.is_empty() && w.status.is_empty() {
                entries.push(Text::new("This folder is empty"));
            }
            entries.push(self.button("Done", Workspace::dismiss));
        }
        if !entries.is_empty() {
            rows.push(Row::new(entries).grow(0).key(7));
        }
    }
    fn panel(&self, w: &Workspace) -> Option<View> {
        let panel = w.panel;
        let dismiss = || {
            self.button(if w.modal() { "Cancel" } else { "Done" }, move |w| {
                if w.panel != panel {
                    return Ok(());
                }
                w.dismiss()
            })
        };
        let answer = |label, choice| {
            self.button(label, move |w| {
                if w.panel != panel {
                    return Ok(());
                }
                w.answer(choice)
            })
        };
        let row = match w.panel {
            Panel::None => return None,
            Panel::Waiting if w.has_io() => Row::new((
                Text::new("Saving…"),
                self.button("Cancel", Workspace::cancel_io),
            )),
            Panel::Waiting => Row::new(vec![Text::new("Waiting for session termination…")]),
            Panel::Confirm(_) => Row::new((
                Text::new("Save changes before closing?"),
                answer("Save", Decision::Save),
                answer("Discard", Decision::Discard),
                answer("Cancel", Decision::Cancel).autofocus(true),
            )),
            Panel::Find => {
                let query = self.term.clone();
                let a = self.term.clone();
                let b = a.clone();
                let c = self.replace.clone();
                let (term, replacement) = (self.term.clone(), self.replace.clone());
                Row::new((
                    self.field(self.term.binding(), "Find", true, move |w| {
                        w.find(&a.get(), None)
                    }),
                    self.button("Next", move |w| w.find(&query.get(), None)),
                    self.field(self.replace.binding(), "Replace", false, move |w| {
                        w.find(&b.get(), Some(&c.get()))
                    }),
                    self.button("Replace all", move |w| {
                        w.find(&term.get(), Some(&replacement.get()))
                    }),
                    dismiss(),
                ))
            }
            Panel::Save(id, _) => {
                let name = self.name.clone();
                let folder = w.folder.clone();
                let save = move |w: &mut Workspace| {
                    if w.panel != panel || w.folder != folder {
                        return Ok(());
                    }
                    w.save_copy(&name.get())
                };
                Row::new((
                    Text::new(if id == w.active() {
                        "Filename".to_owned()
                    } else {
                        let tab = w.tabs.keys().iter().position(|&key| key == id).unwrap() + 1;
                        format!("Tab {tab} · Filename")
                    }),
                    self.field(self.name.binding(), "New filename", true, save.clone())
                        .key(64),
                    self.button("Save as", save),
                    Text::new(if matches!(panel, Panel::Save(_, None)) {
                        "Super+S · Export"
                    } else {
                        ""
                    }),
                    dismiss(),
                ))
            }
            Panel::Open => return None,
        };
        // Do not carry keyboard focus on Discard into the next prompt.
        let key = if matches!(panel, Panel::Confirm(_)) {
            10 + w
                .tabs
                .keys()
                .iter()
                .position(|&id| id == w.active())
                .unwrap() as u64
        } else {
            3
        };
        Some(row.grow(0).key(key))
    }
    fn selection(&self) -> Option<(u64, String)> {
        let w = self.model.borrow();
        if !w.enabled(&Command::Copy) {
            return None;
        }
        Some((self.epoch.get(), w.buffer().selected(VIEW).to_owned()))
    }
    fn finish_cut(&self, revision: u64) {
        if revision == self.epoch.get() {
            self.update(|w| w.command(&Command::Cut));
        }
    }
    fn drawing(&self, env: &Environment) -> View {
        let selection = self.clone();
        let remove = self.clone();
        let paint = self.clone();
        let theme = env.clone();
        let input = self.clone();
        let key = self.clone();
        let point = self.clone();
        let context = self.clone();
        Drawing::new("Document", move |rect, canvas| {
            paint.surface.borrow_mut().paint(
                VIEW,
                &mut paint.model.borrow_mut(),
                &theme,
                rect,
                canvas,
            )
        })
        .on_clipboard(
            move || selection.selection(),
            move |revision| remove.finish_cut(revision),
        )
        .on_text_checked(move |s| {
            let accepted = input.model.borrow_mut().input(s);
            input.changed();
            accepted
        })
        .on_key(move |code, mods, _| {
            let handled = key.model.borrow_mut().key(code, mods);
            if handled {
                key.changed();
            }
            handled
        })
        .on_context_point(move |x, y| {
            let (row, col) = context.surface.borrow().hit(x, y);
            context.update(|w| {
                let b = w.buffer();
                let offset = b.offset(row, col).unwrap_or(b.text().len());
                if !b.view(VIEW).selection().contains(&offset) {
                    w.point(row, col);
                }
                Ok(())
            });
        })
        .on_point(move |x, y| {
            let (row, col) = point.surface.borrow().hit(x, y);
            point.update(|w| {
                w.point(row, col);
                Ok(())
            });
        })
        .context_menu(|m| {
            m.standard_editing()
                .separator()
                .command(Command::Find)
                .command(Command::Save)
        })
    }
    fn extra(&self, slot: u64) -> Scene {
        use editor::ViewId;
        let id = ViewId(slot);
        let reset = std::cell::Cell::new(self.model.borrow_mut().reset_view(id).is_ok());
        let ui = self.clone();
        let surface = Rc::new(RefCell::new(Surface::default()));
        Scene::new(move |env| {
            ui.epoch.get();
            if !reset.get() {
                reset.set(ui.model.borrow_mut().reset_view(id).is_ok());
            }
            let w = ui.model.borrow();
            let caption = caption(w.title(w.active()), w.buffer().dirty(), slot);
            if !reset.get() || w.panel != Panel::None {
                return Text::new("Finish the dialog in Sumi Edit")
                    .padding(12)
                    .window_title(caption);
            }
            let doc = w.active();
            let title = short(w.title(doc), 48);
            let theme = env.clone();
            let paint = ui.clone();
            let drawing = surface.clone();
            let point = ui.clone();
            let hit = surface.clone();
            let input = ui.clone();
            let key = ui.clone();
            let target =
                move |w: &Workspace| w.active() == doc && !w.modal() && w.panel == Panel::None;
            let area = Drawing::new("Document", move |r, c| {
                let mut w = paint.model.borrow_mut();
                if target(&w) {
                    drawing.borrow_mut().paint(id, &mut w, &theme, r, c);
                }
            })
            .on_text_checked(move |text| {
                let mut w = input.model.borrow_mut();
                let accepted = target(&w) && w.input_at(id, text);
                input.changed();
                accepted
            })
            .on_point(move |x, y| {
                let (row, col) = hit.borrow().hit(x, y);
                let mut w = point.model.borrow_mut();
                if target(&w) {
                    w.point_at(id, row, col);
                    point.changed();
                }
            })
            .on_key(move |code, m, _| {
                let mut w = key.model.borrow_mut();
                let handled = target(&w) && w.key_at(id, code, m);
                if handled {
                    key.changed();
                }
                handled
            })
            .read_only(w.buffer().read_only())
            .autofocus(true)
            .key(900);
            Column::new((Text::new(title).grow(0), area))
                .padding(6)
                .window_title(caption)
        })
    }
    fn view(&self, env: &Environment) -> View {
        use Command::*;
        self.epoch.get();
        let w = self.model.borrow();
        let mut rows = vec![];
        if !w.modal() {
            rows.push(
                Row::new(vec![
                    Button::menu("File", |m| {
                        m.command(New)
                            .command(Open)
                            .separator()
                            .command(Save)
                            .command(SaveAs)
                            .separator()
                            .command(Close)
                    }),
                    Button::menu("Edit", |m| m.standard_editing().separator().command(Find)),
                    Button::command(New),
                    Button::command(Open),
                    Button::command(Save),
                    Button::command(Undo),
                    Button::command(Redo),
                    Button::command(Find),
                    {
                        let request = self.views.clone();
                        Button::new("New View", move || request.open()).key(700)
                    },
                ])
                .grow(0)
                .key(1),
            );
            let mut tabs = Vec::new();
            for (index, &id) in w.tabs.keys().iter().enumerate() {
                let dirty = w.docs.model(id).unwrap().dirty();
                let label = format!(
                    "{}{}{}{}",
                    if id == w.active() { "> " } else { "" },
                    index + 1,
                    if dirty { "* " } else { " " },
                    short(w.title(id), 9)
                );
                let tab = self
                    .button(label, move |w| w.switch(id))
                    .key(100 + w.tabs.key(index))
                    .context_menu(|m| {
                        m.command(Save)
                            .command(Close)
                            .command(Custom("kami.close-others".into()))
                    });
                let tab = [Save, Close, Custom("kami.close-others".into())]
                    .into_iter()
                    .fold(tab, |tab, c| {
                        let check = c.clone();
                        let enabled = self.clone();
                        let invoke = self.clone();
                        tab.on_command(
                            c.clone(),
                            move |_| enabled.model.borrow().tab_enabled(id, &check),
                            move |_| invoke.update(|w| w.tab_command(id, &c)),
                        )
                    });
                tabs.push(tab);
            }
            if tabs.len() > 1 {
                tabs.push(self.button("<", |w| {
                    w.reorder(false);
                    Ok(())
                }));
                tabs.push(self.button(">", |w| {
                    w.reorder(true);
                    Ok(())
                }));
            }
            tabs.push(Button::command(Close));
            rows.push(Row::new(tabs).grow(0).key(2));
        }
        if matches!(w.panel, Panel::Open | Panel::Save(..)) {
            self.browser(&w, &mut rows);
        }
        if let Some(panel) = self.panel(&w) {
            rows.push(panel);
        }
        let index = w
            .tabs
            .keys()
            .iter()
            .position(|&id| id == w.active())
            .unwrap();
        rows.push(
            self.drawing(env)
                .read_only(w.buffer().read_only())
                .key(10000 + w.tabs.key(index))
                .autofocus(w.panel == Panel::None),
        );
        let (row, col) = w.buffer().position(VIEW);
        let status = format!(
            "{}    Ln {}  Col {}    UTF-8    {}",
            short(w.title(w.active()), 24),
            row + 1,
            col + 1,
            if w.buffer().read_only() {
                "Read-only above 96 KiB"
            } else {
                &w.status
            }
        );
        rows.push(
            Row::new((
                Text::new(status).grow(1),
                self.button(
                    if w.numbers {
                        "Hide lines"
                    } else {
                        "Show lines"
                    },
                    |w| {
                        w.numbers = !w.numbers;
                        Ok(())
                    },
                ),
                self.button(
                    if w.highlight {
                        "Syntax on"
                    } else {
                        "Syntax off"
                    },
                    |w| {
                        w.highlight = !w.highlight;
                        Ok(())
                    },
                ),
            ))
            .grow(0)
            .key(5),
        );
        let mut root = Column::new(rows).padding(6);
        for c in [
            New, Open, Save, SaveAs, Close, Undo, Redo, Copy, Cut, Paste, Find, SelectAll,
        ] {
            let enabled = self.clone();
            let check = c.clone();
            let invoke = self.clone();
            root = root.on_command(
                c.clone(),
                move |_| enabled.model.borrow().enabled(&check),
                move |_| invoke.update(|w| w.command(&c)),
            );
        }
        root.window_title(caption(w.title(w.active()), w.buffer().dirty(), VIEW.0))
    }
}
fn caption(name: &str, dirty: bool, slot: u64) -> String {
    use sumi_proto::window::MAX_TITLE_BYTES;
    use unicode_segmentation::UnicodeSegmentation;
    let mut title = if slot == VIEW.0 {
        String::new()
    } else {
        format!("View {slot} · ")
    };
    if dirty {
        title.push_str("* ");
    }
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let suffix = " — Sumi Edit";
    for cluster in name.graphemes(true) {
        if title.len() + cluster.len() + "…".len() + suffix.len() > MAX_TITLE_BYTES {
            title.push('…');
            break;
        }
        title.push_str(cluster);
    }
    title.push_str(suffix);
    title
}
fn short(s: &str, n: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if let Some((i, _)) = s.grapheme_indices(true).nth(n) {
        format!("{}…", &s[..i])
    } else {
        s.into()
    }
}
fn specs() -> [Spec; 2] {
    [
        Spec::new(Command::New, "New", Schema::None)
            .unwrap()
            .shortcut(Shortcut {
                key: 17,
                modifiers: mods::CTRL,
            }),
        Spec::new(Command::SaveAs, "Save As", Schema::None)
            .unwrap()
            .shortcut(Shortcut {
                key: 22,
                modifiers: mods::CTRL | mods::SHIFT,
            }),
    ]
}
fn main() -> kami::Result<()> {
    let ui = Ui::new();
    if ui.model.borrow_mut().resume().is_err() {
        ui.model.borrow_mut().status = "Previous document unavailable".into();
    }
    let views = ui.clone();
    let close = ui.clone();
    let cancel = ui.clone();
    let open = ui.clone();
    let export = ui.clone();
    let worker = ui.clone();
    let mut app = App::new("Sumi Edit")
        .size(900, 600)
        .additional_window(ui.views.clone(), "Sumi Edit", move |slot| views.extra(slot))
        .on_document(move |selected| open.receive(selected))
        .on_export(move || export.export())
        .on_background(move || {
            let (token, work) = worker.model.borrow_mut().take_io()?;
            let ui = worker.clone();
            Some(kami::Background::new(work, move |result| {
                ui.update(|w| w.complete_io(token, result));
            }))
        })
        .on_close(move |token, reply| {
            use kami::document::Close;
            let scope = token
                .termination()
                .map_or(Close::Quit, |(_, a)| Close::Session(a));
            close.model.borrow_mut().request_close(scope, reply);
            close.changed();
        })
        .on_event(move |event| {
            if matches!(event, sumi::lifecycle::Event::WillTerminate) {
                // Publication is optional. Only the matching committed session
                // can select this nonce, and no document bytes are stored.
                let _ = cancel.model.borrow().remember();
            }
            if let sumi::lifecycle::Event::TerminationCancelled(a) = event {
                cancel.model.borrow_mut().abort(*a);
                cancel.changed();
            }
        })
        .window("Sumi Edit", move |env| ui.view(env));
    for spec in specs() {
        app = app.command(spec).expect("unique editor command");
    }
    app.run()
}

#[cfg(test)]
mod tests;
