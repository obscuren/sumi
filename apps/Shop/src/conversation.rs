//! Texts to select in, and a field with labels. It is what a window with questions and answers is made
//! of, and says nothing of who answers.
use kami::{Chip, Style, keys, prelude::*};
use std::rc::Rc;

const FIELD: u64 = 10;
/// The first label.
const LABELS: u64 = 20;
const NAMES: [&str; 4] = [
    "Order 1042",
    "Order 1043",
    "Prices 2026",
    "Studio Ink, address for the invoice",
];

const PLAIN: u64 = 1;
const CODE: u64 = 2;
const LIST: u64 = 3;
const QUESTIONS: [(u64, &str); 3] = [
    (PLAIN, "Which orders are not paid?"),
    (CODE, "How do I print a price list?"),
    (LIST, "Which papers are there?"),
];

/// What is asked for, with its answer. The third one is longer than any window.
fn answer(question: u64) -> Rich {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut add = |words: &str, style: Option<Style>| {
        let start = text.len();
        text.push_str(words);
        spans.extend(style.map(|style| (start..text.len(), style)));
    };
    match question {
        CODE => {
            add("Go to the folder with the prices, and run ", None);
            add("print", Some(Style::Code));
            add(" for each file:\n", None);
            let lines = "cd prices\nfor list in *.txt; do\n  print --paper A4 $list\ndone";
            add(lines, Some(Style::Block));
            add("\nThe printer is on the first floor.", None);
        }
        LIST => {
            // Of two lines or more in every window, so two can be selected that a field takes.
            add(
                "There are 80 papers in the back room, sorted by how thick they are. Each of them \
                 has a sample in the folder on the counter, so nobody has to go there to find out \
                 how it looks and feels, or how the ink stays on it.\n",
                None,
            );
            for number in 1..=80 {
                let gram = 60 + number * 5;
                add(&format!("Paper {number}, {gram} g"), Some(Style::Item));
                add("\n", None);
            }
            add("That is all.", None);
        }
        _ => add(
            "Two orders are not paid.\nOrder 1042 is from North Paper.\nOrder 1043 is from Studio Ink.\n\
             Both were sent on 2 June, and the invoices went out by mail on the same day.",
            None,
        ),
    }
    Rich {
        text: text.into(),
        spans: spans.into(),
    }
}

#[derive(Clone)]
pub struct Page {
    question: State<Vec<u64>>,
    text: State<String>,
    labels: State<Vec<u64>>,
    /// What was done last, for whoever looks at the page.
    done: State<String>,
}
impl Page {
    pub fn new() -> Self {
        Self {
            question: State::new(vec![PLAIN]),
            text: State::new(String::new()),
            labels: State::new((LABELS..).take(NAMES.len()).collect()),
            done: State::new("Nothing was sent.".into()),
        }
    }
    pub fn view(&self) -> View {
        let question = self.question.get().first().copied().unwrap_or(PLAIN);
        let questions = QUESTIONS.map(|(key, text)| (key, text.into())).to_vec();
        let list = FileTree::new(questions, self.question.binding()).label("Questions");
        // With the question as its key a new answer starts at its top, with nothing selected.
        let answer = Paragraph::rich(answer(question)).label("Answer").large();
        let answer = Scroll::new(answer).key(question);
        let labels = self.labels.get();
        let (send, keyed) = (self.clone(), self.clone());
        let field = TextEditor::new(self.text.binding())
            .label("Your question")
            .key(FIELD)
            .autofocus(true)
            .chips(labels.iter().map(|key| self.label(*key)).collect())
            .on_key(move |code, _, repeat| {
                if code == keys::RETURN && !repeat {
                    keyed.send()
                }
                code == keys::RETURN
            })
            .only_with_in_view(labels.clone());
        let send = Button::new("Send", move || send.send()).only_with_in_view(labels);
        Column::new((
            Row::new((list.grow(2), answer.grow(5))),
            field,
            Row::new((send.grow(0), Text::new(self.done.get()))).grow(0),
        ))
    }
    fn label(&self, key: u64) -> Chip {
        let name = NAMES[(key - LABELS) as usize];
        let (removes, shows) = (self.labels.clone(), self.done.clone());
        Chip {
            key,
            label: name.into(),
            remove: Some(Rc::new(move || {
                removes.update(|all| all.retain(|its| *its != key));
            })),
            press: Some(Rc::new(move || shows.set(format!("{name} goes along.")))),
        }
    }
    fn send(&self) {
        let letters = self.text.get().chars().count();
        if letters > 0 {
            let labels = self.labels.get().len();
            self.done
                .set(format!("Sent with {labels} labels and {letters} letters."));
            self.text.set(String::new());
        }
    }
}
