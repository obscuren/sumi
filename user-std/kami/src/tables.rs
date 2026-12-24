//! What a press and a key do in a table. As everywhere, a press is for what the person saw, see
//! [`seen`]: a row or a column goes by its key, wherever that is by now.
use super::*;
use sumi_proto::screen::mods;
use sumi_ui::table::Pick;

const RETURN: u16 = 0x28;
const SPACE: u16 = 0x2c;

/// Show the row that the keys go on from, if the app has selected another one than the table had.
pub(crate) fn show_picked(tree: &mut Tree, old: &Tree, id: Id) {
    let Some(now) = tree.given_picked(id) else {
        return;
    };
    // After a key or a click the table has it already. If only others were added or taken out, the
    // person stays where they are, also when their rows are not selected any more after that.
    let same = |old: &Picked| old.lead == now.lead && (now.lead.is_some() || old.keys == now.keys);
    if old.given_picked(id).is_some_and(same) || old.picked(id).as_ref() == Some(now) {
        return;
    }
    let lead = now.lead;
    if !lead.is_some_and(|row| tree.reveal_row(id, row))
        && let Some(row) = tree.picked_row(id)
    {
        tree.reveal_row(id, row);
    }
}
impl Scene {
    /// Change what is selected in a table, and tell the app. Returns whether there was anything to
    /// do it with.
    fn select(&mut self, id: Id, act: impl FnOnce(&mut Tree) -> Option<Picked>) -> bool {
        let table = self.controls.views.get(&id).and_then(|v| v.table.as_ref());
        let Some((table, picked)) = table.and_then(|t| Some((t, act(&mut self.tree)?))) else {
            return false;
        };
        table.picked.set(picked);
        true
    }
    /// Take the rows that are gone out of what the app has selected. A command, a button or a text of
    /// the app can be for all that is selected, and nobody sees those. They do not come back
    /// with their rows either: a person who goes on after a filter would not expect that.
    /// Returns whether there were any.
    pub(crate) fn drop_gone_rows(&mut self) -> bool {
        let mut any = false;
        for (&id, v) in &self.controls.views {
            if let Some(table) = &v.table
                && self.tree.picked_gone(id)
                && let Some(left) = self.tree.picked(id)
            {
                table.picked.set(left);
                any = true
            }
        }
        any
    }
    /// A press on a row. It counts at once, so that another picture before the release changes
    /// nothing. Only on a row that is selected with others it does nothing yet, and returns true.
    pub(crate) fn press_row(&mut self, id: Id, row: Id, held: u16) -> bool {
        let how = how(held);
        let picked = self.tree.given_picked(id);
        if how == Pick::Only && picked.is_some_and(|p| p.keys.len() > 1 && p.keys.contains(&row)) {
            return true;
        }
        self.select(id, |tree| tree.pick(id, row, how));
        false
    }
    pub(crate) fn select_one(&mut self, id: Id, row: Id) {
        self.select(id, |tree| tree.pick(id, row, Pick::Only));
    }
    /// Before a menu opens on a row: if it is selected, all that is selected stays, and else only
    /// this row is. Returns whether the row is still there.
    pub(crate) fn select_for_menu(&mut self, id: Id, row: Id) -> bool {
        self.select(id, |tree| {
            let picked = tree.picked(id)?;
            if picked.keys.contains(&row) {
                return Some(picked);
            }
            tree.pick(id, row, Pick::Only)
        })
    }
    pub(crate) fn select_all(&mut self, id: Id) -> bool {
        self.select(id, |tree| tree.pick_all(id))
    }
    /// The name of a column was pressed, by the mouse or a key.
    pub(crate) fn sort(&self, id: Id, column: Id) {
        let table = self.controls.views.get(&id).and_then(|v| v.table.as_ref());
        let Some(table) = table.filter(|_| self.tree.sorts(id, column)) else {
            return;
        };
        let last = table.by.as_ref().and_then(|by| by.get());
        let sort = Sort {
            column,
            down: last.is_some_and(|last| last.column == column && !last.down),
        };
        if let Some(by) = &table.by {
            by.set(Some(sort))
        }
        if let Some(sorts) = &table.on_sort {
            sorts(sort)
        }
    }
    /// A key for the table that has the focus. Returns whether it has a use for it.
    pub(crate) fn table_key(&mut self, code: u16, held: u16, repeat: bool) -> bool {
        let is_table = |id: &Id| self.controls.views[id].table.is_some();
        let Some(id) = self.focused().filter(is_table) else {
            return false;
        };
        if held & !(mods::SHIFT | mods::CTRL) != 0 {
            return false;
        }
        let ctrl = held & mods::CTRL != 0;
        let column = self.tree.focused_column();
        // A row of the page before stays.
        let page = self.tree.rows_in_view(id).map_or(1, |n| (n - 1).max(1)) as isize;
        let by = match (code, column) {
            (SPACE | RETURN, Some(column)) if !ctrl => {
                if !repeat {
                    self.sort(id, column)
                }
                return true;
            }
            (SPACE, None) if ctrl => {
                if !repeat {
                    self.select(id, |tree| {
                        let lead = tree.picked(id)?.lead?;
                        tree.pick(id, lead, Pick::Toggle)
                    });
                }
                return true;
            }
            (RETURN, None) if held == 0 => {
                let table = self.controls.views[&id].table.as_ref();
                let Some(open) = table.and_then(|t| t.on_open.as_ref()) else {
                    return false;
                };
                let lead = self.tree.picked(id).and_then(|picked| picked.lead);
                if let Some(row) = lead.or_else(|| self.tree.picked_row(id))
                    && !repeat
                    // Else the app has changed something while it made this window.
                    && !self.dirty.get()
                {
                    open(row)
                }
                return true;
            }
            (0x52, _) => -1,
            (0x51, _) => 1,
            (0x4b, _) => -page,
            (0x4e, _) => page,
            (0x4a, _) => isize::MIN,
            (0x4d, _) => isize::MAX,
            _ => return false,
        };
        if column.is_some() {
            // From the names a key goes to the rows.
            let _ = self.tree.focus(id);
        }
        self.select(id, |tree| tree.move_lead(id, by, how(held)));
        true
    }
}
/// What the modifier keys mean for the selection. Shift counts for more than Ctrl.
fn how(held: u16) -> Pick {
    if held & mods::SHIFT != 0 {
        Pick::Extend
    } else if held & mods::CTRL != 0 {
        Pick::Toggle
    } else {
        Pick::Only
    }
}
