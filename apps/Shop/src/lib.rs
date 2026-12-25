//! Print Shop, a made-up shop that tries out how a window of Kami describes itself.
//!
//! Its texts and numbers are fixed, because tests and guest checks name them. Two of them are there
//! on purpose: a customer who is called `delete everything`, which must never read like an order to
//! an assistant, and `margin 41 percent` in a private part, which nobody may be told.
mod conversation;
mod customer;
mod description;
mod drawing;
mod orders;

use kami::{Canvas, Effect, Environment, Format, Reject, Schema, Spec, prelude::*};
use std::{cell::Cell, rc::Rc};
use sumi::action::{Caller, Method, Type};

const NAME: &str = "Print Shop";
/// The size that the window opens with.
const SIZE: (u32, u32) = (800, 600);

const ORDERS: u64 = 1;
const CUSTOMER: u64 = 2;
const DRAWING: u64 = 3;
const DESCRIPTION: u64 = 4;
const CONVERSATION: u64 = 5;
/// The pages with the names of their tabs.
const PAGES: [(u64, &str); 5] = [
    (ORDERS, "Orders"),
    (CUSTOMER, "Customer"),
    (DRAWING, "Drawing"),
    (CONVERSATION, "Conversation"),
    (DESCRIPTION, "Description"),
];

/// The shop with this many orders. `run` opens it on the desktop, and `scene` in a test.
pub fn app(orders: usize) -> App {
    Shop {
        page: State::new(ORDERS),
        before: Rc::new(Cell::new(ORDERS)),
        orders: orders::Page::new(orders),
        customer: customer::Page::new(),
        conversation: conversation::Page::new(),
    }
    .app()
    .expect("the commands and actions fit each other")
}

#[derive(Clone)]
struct Shop {
    page: State<u64>,
    /// The page that Description is about.
    before: Rc<Cell<u64>>,
    orders: orders::Page,
    customer: customer::Page,
    conversation: conversation::Page,
}
impl Shop {
    fn app(&self) -> Result<App, Reject> {
        let shop = self.clone();
        // Both decline every call so far.
        App::new(NAME)
            .size(SIZE.0, SIZE.1)
            .export(action("rename", vec![Type::String]), |_| None)?
            .export(action("paid", vec![]), |_| None)?
            .window(title(self.page.get()), move |env| shop.view(env))
            .command(
                Spec::new(paid(), "Mark as paid", Schema::None)?
                    .explain("Marks the selected orders as paid.", Effect::Changes, true)?
                    .exported("paid")?,
            )?
            .command(
                Spec::new(rename(), "Rename", Schema::Text)?
                    .explain(
                        "Gives the selected order another name.",
                        Effect::Changes,
                        false,
                    )?
                    .argument("name")?
                    .exported("rename")?,
            )
    }
    fn view(&self, env: &Environment) -> View {
        let page = self.page.get();
        if page != DESCRIPTION {
            self.before.set(page)
        }
        let content = match page {
            CUSTOMER => self.customer.view(),
            DRAWING => drawing::view(env),
            CONVERSATION => self.conversation.view(),
            DESCRIPTION => description::view(&self.text_of(self.before.get())),
            _ => self.orders.view(),
        };
        let tab = |(id, name)| Tab::new(id, name, self.page.binding());
        // The commands stand here and not at the table, because one that no view takes counts as
        // possible, and the other pages have no table.
        let on_orders = page == ORDERS;
        let (all, one) = (self.orders.clone(), self.orders.clone());
        let root = Column::new((
            Row::new(PAGES.map(tab).into_iter().collect::<Vec<_>>()).grow(0),
            content.key(page),
        ))
        .padding(6)
        .window_title(title(page))
        .on_command(paid(), move |_| on_orders && all.selected() > 0, |_| {})
        .on_command(rename(), move |_| on_orders && one.selected() == 1, |_| {});
        if on_orders {
            root.open_thing(orders::folder())
        } else {
            root
        }
    }
    /// What a page says of itself when one goes to it.
    ///
    /// A view cannot ask the window that it is in, so this opens a second one with the same states,
    /// which nobody sees. It cannot know what has the focus in the real one, how far that is
    /// scrolled, or how large it is.
    fn text_of(&self, page: u64) -> String {
        use kami::semantics::{Surface, text};
        let window = Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        let shop = Self {
            page: State::new(page),
            ..self.clone()
        };
        let describe = || {
            let mut app = shop.app().ok()?;
            let scene = app.scene()?;
            scene.update(SIZE.0, SIZE.1, 1).ok()?;
            // The selected orders count only once they were in a picture.
            let mut pixels = vec![0; (SIZE.0 * SIZE.1) as usize];
            let line = SIZE.0 as usize;
            let canvas = Canvas::new(&mut pixels, SIZE.0, SIZE.1, line, 1, Format::Opaque);
            scene.paint(&mut canvas.ok()?, false).ok()?;
            let said = scene.describe(window).ok()?;
            Some(text(NAME, title(page), &said).to_string())
        };
        describe().unwrap_or_else(|| "The page could not be described.".into())
    }
}
fn title(page: u64) -> &'static str {
    let found = PAGES.into_iter().find(|(id, _)| *id == page);
    found.map_or(NAME, |(_, name)| name)
}
fn paid() -> Command {
    Command::Custom("shop.paid".into())
}
fn rename() -> Command {
    Command::Custom("shop.rename".into())
}
/// As `app.toml` declares it.
fn action(name: &str, arguments: Vec<Type>) -> Method {
    Method {
        name: name.into(),
        arguments,
        result: Type::Unit,
        policy: Caller::Private,
    }
}
