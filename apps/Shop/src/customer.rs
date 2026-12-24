//! A form with one of each thing that can be filled in, a password and a private part.
use kami::prelude::*;

const PASSWORD: u64 = 1;
const PAPER: u64 = 1;
const CARD: u64 = 2;

#[derive(Clone)]
pub struct Page {
    name: State<String>,
    email: State<String>,
    phone: State<String>,
    by_mail: State<bool>,
    print_on: State<u64>,
}
impl Page {
    pub fn new() -> Self {
        Self {
            name: State::new(String::new()),
            email: State::new("ink@studio.test".into()),
            phone: State::new(String::new()),
            by_mail: State::new(true),
            print_on: State::new(PAPER),
        }
    }
    pub fn view(&self) -> View {
        let field = |label, text: &State<String>| TextEditor::new(text.binding()).label(label);
        let choice = |label, id| Radio::new(label, id, self.print_on.binding());
        Column::new(vec![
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
            Password::new(PASSWORD, "Portal password"),
            // For whoever stands at the counter, and for nobody else.
            Row::new(Text::new("margin 41 percent")).grow(0).private(),
        ])
    }
}
