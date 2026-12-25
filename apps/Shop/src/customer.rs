//! A form with one of each thing that can be filled in, a password and a private part.
use kami::{keys::F1, prelude::*};

const PASSWORD: u64 = 1;
const PAPER: u64 = 1;
const CARD: u64 = 2;
const HELP: u64 = 2;

#[derive(Clone)]
pub struct Page {
    name: State<String>,
    email: State<String>,
    phone: State<String>,
    by_mail: State<bool>,
    print_on: State<u64>,
    /// What the password is, in a dialog over the page.
    help: State<bool>,
}
impl Page {
    pub fn new() -> Self {
        Self {
            name: State::new(String::new()),
            email: State::new("ink@studio.test".into()),
            phone: State::new(String::new()),
            by_mail: State::new(true),
            print_on: State::new(PAPER),
            help: State::new(false),
        }
    }
    pub fn view(&self) -> View {
        let field = |label, text: &State<String>| TextEditor::new(text.binding()).label(label);
        let choice = |label, id| Radio::new(label, id, self.print_on.binding());
        let (help, done) = (self.help.clone(), self.help.clone());
        let mut views = vec![
            // The label of a field is only for readers, so a person needs a text.
            Text::new("Name (required)"),
            field("Name", &self.name).required(true),
            Text::new("Email (required)"),
            field("Email", &self.email)
                .required(true)
                .describe("Invoices go to this address."),
            Text::new("Phone"),
            field("Phone", &self.phone),
            Checkbox::new("Send the invoice by mail", self.by_mail.binding()),
            Row::new((
                Text::new("Print on"),
                choice("Paper", PAPER),
                choice("Card", CARD),
            ))
            .label("Print on")
            .grow(0),
            Text::new("Portal password"),
            // So a dialog opens while somebody types a password. A Return for that must not close it.
            Password::new(PASSWORD, "Portal password").on_key(move |code, _, repeat| {
                if code == F1 && !repeat {
                    help.set(true)
                }
                code == F1
            }),
            // For whoever stands at the counter, and for nobody else.
            Row::new(Text::new("margin 41 percent")).grow(0).private(),
        ];
        if self.help.get() {
            let asks = Column::new((
                Text::new("The shop has sent it to you on paper."),
                Row::new(Button::new("OK", move || done.set(false))).grow(0),
            ));
            views.push(Dialog::new(asks.padding(8)).grow(0).key(HELP))
        }
        Column::new(views)
    }
}
