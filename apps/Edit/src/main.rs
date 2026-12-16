#![allow(non_snake_case)]
pub mod editor;
mod surface;
mod workspace;

use kami::{Environment, Schema, Shortcut, Spec, document::Decision, prelude::*};
use std::{cell::RefCell, rc::Rc};
use sumi_proto::screen::mods;
use surface::Surface;
use workspace::{Panel, VIEW, Workspace};

#[derive(Clone)]
struct Ui {
    model: Rc<RefCell<Workspace>>,
    surface: Rc<RefCell<Surface>>,
    epoch: State<u64>,
    term: State<String>,
    replace: State<String>,
    name: State<String>,
}
impl Ui {
    fn new() -> Self {
        Self {
            model: Rc::new(RefCell::new(Workspace::start())),
            surface: Default::default(),
            epoch: State::new(0),
            term: State::new(String::new()),
            replace: State::new(String::new()),
            name: State::new(String::new()),
        }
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
        if let Err(e) = f(&mut w) {
            w.report(e);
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
                    0x29 => ui.update(|w| {
                        w.panel = Panel::None;
                        Ok(())
                    }),
                    _ => return false,
                }
                true
            })
    }
    fn panel(&self, w: &Workspace) -> Option<View> {
        let dismiss = || {
            self.button("Done", |w| {
                w.panel = Panel::None;
                Ok(())
            })
        };
        let row = match w.panel {
            Panel::None => return None,
            Panel::Confirm(_) => Row::new((
                Text::new("Save changes before closing?"),
                self.button("Save", |w| w.answer(Decision::Save)),
                self.button("Discard", |w| w.answer(Decision::Discard)),
                self.button("Cancel", |w| w.answer(Decision::Cancel))
                    .autofocus(true),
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
            Panel::Save(_) => {
                let name = self.name.clone();
                let entered = name.clone();
                Row::new((
                    Text::new("App storage"),
                    self.field(self.name.binding(), "New filename", true, move |w| {
                        w.save_copy(&entered.get())
                    }),
                    self.button("Save as", move |w| w.save_copy(&name.get())),
                    dismiss(),
                ))
            }
            Panel::Open => {
                let mut items = vec![Text::new(if w.files.is_empty() {
                    "App storage is empty"
                } else {
                    "App storage"
                })];
                if w.page > 0 {
                    items.push(self.button("Prev", |w| {
                        w.page -= 1;
                        Ok(())
                    }));
                }
                for name in w.files.iter().skip(3 * w.page).take(3) {
                    let label = short(name, 14);
                    let name = name.clone();
                    items.push(self.button(label, move |w| w.open(&name)));
                }
                if w.files.len() > 3 * (w.page + 1) {
                    items.push(self.button("More", |w| {
                        w.page += 1;
                        Ok(())
                    }));
                }
                items.push(dismiss());
                Row::new(items)
            }
        };
        Some(row.grow(0).key(3))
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
            paint
                .surface
                .borrow_mut()
                .paint(&mut paint.model.borrow_mut(), &theme, rect, canvas)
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
    fn view(&self, env: &Environment) -> View {
        use Command::*;
        self.epoch.get();
        let w = self.model.borrow();
        let mut rows = vec![];
        if !matches!(w.panel, Panel::Confirm(_)) {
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
                    .context_menu(|m| m.command(Save).command(Close));
                let tab = [Save, Close].into_iter().fold(tab, |tab, c| {
                    let ui = self.clone();
                    tab.on_command(
                        c.clone(),
                        |_| true,
                        move |_| {
                            ui.update(|w| {
                                w.switch(id)?;
                                w.command(&c)
                            })
                        },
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
        root
    }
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
    let close = ui.clone();
    let open = ui.clone();
    let mut app = App::new("Sumi Edit")
        .size(900, 600)
        .on_document(move |selected| open.receive(selected))
        .can_close(move || {
            let ready = close.model.borrow_mut().can_close();
            if !ready {
                close.changed();
            }
            ready
        })
        .window("Sumi Edit", move |env| ui.view(env));
    for spec in specs() {
        app = app.command(spec).expect("unique editor command");
    }
    app.run()
}

#[cfg(test)]
mod tests;
