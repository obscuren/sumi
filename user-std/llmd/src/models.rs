//! `/etc/models.toml`: the models an administrator lists.
//!
//! ```toml
//! default = "mac"
//!
//! [model.mac]
//! kind = "chat-completions"
//! address = "http://10.0.2.2:8081/v1"
//! model = "Qwen3.8-27B-MLX-4bit"
//! place = "My Mac"
//! plain_http = true
//! effort = "low"
//! tools = true
//! called = "Qwen3.8 27B"
//! ```
//!
//! - The name (`mac`) is 1 to [`NAME_MAX`] small letters, digits and hyphens.
//! - `kind` says how the server is spoken to. `chat-completions` is the only one.
//! - `address` is where the server's interface starts, without `/chat/completions`.
//! - `model` is what the server calls the model. Without it the server is asked at each question,
//!   and must have exactly one.
//! - `place` is the computer it runs on, for the person who asks: at most [`PLACE_MAX`] bytes, and no
//!   characters that cannot be shown.
//! - `plain_http` (false unless given) allows an `http` address, and only one that stays on this
//!   machine: `localhost`, 127.0.0.0/8, or 10.0.2.2, which is QEMU's host.
//! - `effort`, `temperature`, `top_p` and `top_k` go to the server with every question, and only if
//!   they are there: [`Settings`]. No client can choose them.
//! - `tools` (false unless given) says that the model and its server can call tools. `llmd` only tells
//!   it to clients, which then offer some.
//! - `called` is what the model is, for the person and for the model itself: 1 to [`CALLED_MAX`]
//!   letters, none of which cannot be shown.
//!
//! A model that is listed wrongly is kept with the reason and leaves the others alone. A key that
//! is not known is an error, so that nobody believes that a password in this file is used, or safe.
//!
//! **The reasons are for whoever asks a model**, not only for the administrator. So they quote
//! nothing of the file but a good name: they give the line instead.

use sumi_http::Url;
use sumi_http::host_port::Target;
use sumi_proto::llm::{
    CALLED_MAX, Details, MODELS_MAX, Model, NAME_MAX, PLACE_MAX, Unusable, is_unseen,
};
use toml::de::{DeTable, DeValue};

use crate::marks::Marks;

/// The longest file that is read, in bytes.
pub const FILE_MAX: usize = 64 * 1024;

/// The one `kind` there is.
const CHAT_COMPLETIONS: &str = "chat-completions";
/// The Mac or PC that QEMU runs on, as its guest sees it.
const QEMU_HOST: Target = Target::Addr([10, 0, 2, 2]);

/// What `effort` can be. There is no `high`: some models know no such word, and stop at it.
const EFFORTS: [&str; 3] = ["none", "low", "medium"];
/// The highest `top_k`.
const TOP_K_MAX: u16 = 1000;

/// What the server is told of how to answer. What is none is not sent, and the server decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// How hard the model thinks: one of [`EFFORTS`].
    pub effort: Option<&'static str>,
    /// 0 to 2.
    pub temperature: Option<Thousandths>,
    /// Above 0, up to 1.
    pub top_p: Option<Thousandths>,
    /// 1 to [`TOP_K_MAX`].
    pub top_k: Option<u16>,
}

/// A number with at most three digits after the point. As a whole number of thousandths it has one
/// form, however the file writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Thousandths(u16);

impl Thousandths {
    /// The number, which prints with these digits and no others: the division gives the `f64` that
    /// is nearest to them, and the shortest text of that is what is printed.
    #[must_use]
    pub fn number(self) -> f64 {
        f64::from(self.0) / 1000.0
    }

    /// The number `value`, if it is one of at most `max` and has no more digits.
    fn read(value: &DeValue, max: u16) -> Option<Thousandths> {
        let number = match value {
            DeValue::Float(number) => number.as_str().parse().ok()?,
            _ => f64::from(whole(value)?),
        };
        // What is below 0, too large or no number becomes some `u16` here, which is not equal to it.
        let near = Thousandths((number * 1000.0).round() as u16);
        (near.number() == number && near.0 <= max * 1000).then_some(near)
    }
}

/// A model that can be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// What a client calls it.
    pub name: String,
    /// Where questions go: the file's address with `/chat/completions` added.
    pub address: Url,
    /// Where the server lists its models: the file's address with `/models` added.
    pub list: Url,
    /// What the server calls it. None if the server has to be asked.
    pub model: Option<String>,
    /// The computer it runs on, for a person.
    pub place: String,
    /// It runs on this computer.
    pub here: bool,
    /// What goes along with every question.
    pub settings: Settings,
    /// It can call tools.
    pub tools: bool,
    /// What it is, for a person.
    pub called: Option<String>,
}

/// The administrator's list. An empty one is that of a missing file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    /// At most [`MODELS_MAX`], in the file's order, no two with one name.
    entries: Vec<Entry>,
    /// The entries that cannot be used.
    bad: Vec<Unusable>,
    /// Those whose name is none, which must not be repeated: only the reason may be told.
    nameless: Vec<Unusable>,
    /// The name of an entry, good or not, or why the default that the file names is none.
    default: Option<Result<String, String>>,
}

/// What [`List::find`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found<'a> {
    Good(&'a Entry),
    /// It is listed, or is the default, but cannot be used. Why, for the person who asks.
    Bad(&'a str),
    /// There is no such model. For the default: the file names none.
    None,
}

impl List {
    /// Reads the file's `text`.
    ///
    /// # Errors
    ///
    /// Why nothing in it can be used, for the person who asks a model.
    pub fn parse(text: &str) -> Result<List, String> {
        if text.len() > FILE_MAX {
            return Err("the list of models is longer than 64 KiB".into());
        }
        // Of the byte `at`, counted from 1.
        let line = |at: usize| 1 + text.bytes().take(at).filter(|&b| b == b'\n').count();
        let file = DeTable::parse(text).map_err(|e| {
            let at = e.span().map_or(0, |span| span.start);
            format!("the list of models cannot be read at line {}", line(at))
        })?;

        let mut list = List::default();
        let mut default = None;
        for (key, value) in file.get_ref() {
            match (key.get_ref().as_ref(), value.get_ref()) {
                ("default", value) => default = Some(value.as_str()),
                ("model", DeValue::Table(models)) => {
                    // The table is in the order of the names.
                    let mut models: Vec<_> = models.iter().collect();
                    models.sort_by_key(|(name, _)| name.span().start);
                    for (name, value) in models {
                        list.add(
                            name.get_ref(),
                            line(name.span().start),
                            value.get_ref(),
                            &line,
                        );
                    }
                }
                ("model", _) => {
                    return Err("the list of models: model is not a table".into());
                }
                _ => {
                    return Err(format!(
                        "the list of models has a key that is not known, in line {}",
                        line(key.span().start)
                    ));
                }
            }
        }
        list.default = default.map(|name| {
            let name = name.ok_or("the list of models: default is not a text")?;
            match list.named(name) {
                Found::Good(_) | Found::Bad(_) => Ok(name.into()),
                Found::None if is_name(name) => {
                    Err(format!("the default model, {name}, is not in the list"))
                }
                Found::None => Err("the default model is not in the list".into()),
            }
        });
        Ok(list)
    }

    /// The models that can be asked, in the file's order, with their `marks`. They always fit in a
    /// [`Models`](sumi_proto::llm::Models).
    #[must_use]
    pub fn models(&self, marks: &Marks) -> Vec<Model> {
        let default = match &self.default {
            Some(Ok(name)) => Some(name),
            _ => None,
        };
        self.entries
            .iter()
            .map(|entry| Model {
                name: entry.name.clone(),
                place: entry.place.clone(),
                here: entry.here,
                default: default == Some(&entry.name),
                mark: marks.of(entry),
            })
            .collect()
    }

    /// What else there is to tell of the models that can be asked, in the same order.
    #[must_use]
    pub fn details(&self) -> Vec<Details> {
        self.entries
            .iter()
            .map(|entry| Details {
                name: entry.name.clone(),
                tools: entry.tools,
                called: entry.called.clone(),
            })
            .collect()
    }

    /// The entries that cannot be asked, in the file's order: as many as fit in a
    /// [`Models`](sumi_proto::llm::Models) beside the models. One whose name is none is not among
    /// them: [`trouble`](List::trouble) tells of it.
    #[must_use]
    pub fn unusable(&self) -> Vec<Unusable> {
        let room = MODELS_MAX - self.entries.len();
        self.bad.iter().take(room).cloned().collect()
    }

    /// What is wrong with the file or its default, and not only with an entry that
    /// [`unusable`](List::unusable) shows. One reason, the weightiest: the default that the file
    /// names cannot be used, an entry has a name that is none (the first such), or there are too
    /// many entries to show.
    #[must_use]
    pub fn trouble(&self) -> Option<String> {
        if let Found::Bad(why) = self.find("") {
            return Some(match &self.default {
                // Its reason stands with its name, and does not say that it is the default. If there
                // is no room for it there, it is told here.
                Some(Ok(name)) if self.unusable().iter().any(|bad| bad.name == *name) => {
                    format!("the default model, {name}, cannot be used")
                }
                _ => why.into(),
            });
        }
        if let Some(first) = self.nameless.first() {
            return Some(first.why.clone());
        }
        (self.entries.len() + self.bad.len() > MODELS_MAX)
            .then(|| "the list of models has more entries than can be shown".into())
    }

    /// A list in which nothing can be used, for tests: no reason of a file's is as long as one may
    /// be.
    #[cfg(test)]
    pub fn of_bad(bad: Vec<Unusable>) -> List {
        List {
            bad,
            ..List::default()
        }
    }

    /// The model `name`, or the default if that is empty.
    #[must_use]
    pub fn find(&self, name: &str) -> Found<'_> {
        match &self.default {
            _ if !name.is_empty() => self.named(name),
            Some(Ok(default)) => self.named(default),
            Some(Err(why)) => Found::Bad(why),
            None => Found::None,
        }
    }

    /// The entry with exactly this name, which can be a bad one.
    fn named(&self, name: &str) -> Found<'_> {
        if let Some(entry) = self.entries.iter().find(|entry| entry.name == name) {
            return Found::Good(entry);
        }
        let mut bad = self.bad.iter().chain(&self.nameless);
        bad.find(|bad| bad.name == name)
            .map_or(Found::None, |bad| Found::Bad(&bad.why))
    }

    /// Adds the entry `name`, which stands in line `at`, to the good or the bad ones. `line` gives
    /// the line of a byte.
    fn add(&mut self, name: &str, at: usize, value: &DeValue, line: &dyn Fn(usize) -> usize) {
        if !is_name(name) {
            let why = format!(
                "the list of models, line {at}: a model's name is 1 to {NAME_MAX} small letters, \
                 digits and hyphens"
            );
            let name = name.into();
            return self.nameless.push(Unusable { name, why });
        }
        let entry = if self.entries.len() == MODELS_MAX {
            Err(format!("{name}: only {MODELS_MAX} models can be listed"))
        } else {
            read_entry(name, value, line).map_err(|why| format!("{name}: {why}"))
        };
        match entry {
            Ok(entry) => self.entries.push(entry),
            Err(why) => {
                let name = name.into();
                self.bad.push(Unusable { name, why });
            }
        }
    }
}

fn is_name(name: &str) -> bool {
    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=NAME_MAX).contains(&name.len()) && name.bytes().all(good)
}

/// Reads the keys of the entry `name`. The error does not name it.
fn read_entry(name: &str, value: &DeValue, line: &dyn Fn(usize) -> usize) -> Result<Entry, String> {
    let keys = value.as_table().ok_or("it is not a table of keys")?;
    let (mut kind, mut address, mut model, mut place) = (None, None, None, None);
    let mut called = None;
    let (mut plain_http, mut tools) = (false, false);
    let mut settings = Settings::default();
    for (key, value) in keys {
        let (name, value) = (key.get_ref().as_ref(), value.get_ref());
        let text = match name {
            "kind" => &mut kind,
            "address" => &mut address,
            "model" => &mut model,
            "place" => &mut place,
            "called" => &mut called,
            "plain_http" => {
                plain_http = value
                    .as_bool()
                    .ok_or("plain_http is neither true nor false")?;
                continue;
            }
            "tools" => {
                tools = value.as_bool().ok_or("tools is neither true nor false")?;
                continue;
            }
            "effort" | "temperature" | "top_p" | "top_k" => {
                set(&mut settings, name, value)?;
                continue;
            }
            _ => {
                let line = line(key.span().start);
                return Err(format!("line {line} has a key that is not known"));
            }
        };
        *text = Some(
            value
                .as_str()
                .ok_or_else(|| format!("{name} is not a text"))?,
        );
    }
    let given = |text: Option<&str>, key: &str| {
        text.filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("{key} is missing"))
    };
    let (kind, address) = (given(kind, "kind")?, given(address, "address")?);
    if model.is_some_and(|model| model.trim().is_empty()) {
        return Err("model is empty".into());
    }
    if called.is_some_and(|called| called.trim().is_empty()) {
        return Err("called is empty".into());
    }
    let place = given(place, "place")?;

    if kind != CHAT_COMPLETIONS {
        return Err(format!("kind can only be {CHAT_COMPLETIONS}"));
    }
    if place.len() > PLACE_MAX {
        return Err(format!("place is longer than {PLACE_MAX} bytes"));
    }
    if called.is_some_and(|called| called.chars().count() > CALLED_MAX) {
        return Err(format!("called is longer than {CALLED_MAX} letters"));
    }
    for (key, text) in [("place", Some(&*place)), ("called", called)] {
        if text.is_some_and(|text| text.contains(|c: char| c.is_control() || is_unseen(c))) {
            return Err(format!("{key} has characters that cannot be shown"));
        }
    }
    if address.contains(['?', '#']) {
        return Err("address cannot have a ? or a #".into());
    }
    // `Url`'s own words quote the address.
    let below = |path| {
        Url::parse(&format!("{}/{path}", address.trim_end_matches('/')))
            .map_err(|_| "address is not an http:// or https:// address that can be used")
    };
    let (address, list) = (below("chat/completions")?, below("models")?);
    let here = is_here(address.host());
    if !address.secure() {
        if !here && *address.host() != QEMU_HOST {
            return Err("plain http is not allowed for this address".into());
        }
        if !plain_http {
            return Err("an http address needs plain_http = true".into());
        }
    }
    Ok(Entry {
        name: name.into(),
        address,
        list,
        model: model.map(str::to_owned),
        place,
        here,
        settings,
        tools,
        called: called.map(str::to_owned),
    })
}

/// Takes the `value` of `key` into `settings`. The error says what it can be.
fn set(settings: &mut Settings, key: &str, value: &DeValue) -> Result<(), &'static str> {
    match key {
        "effort" => {
            let word = value.as_str().unwrap_or_default();
            let effort = EFFORTS.into_iter().find(|effort| *effort == word);
            settings.effort = Some(effort.ok_or(
                "effort can only be none, low or medium. Leave it out for the most thinking.",
            )?);
        }
        "temperature" => {
            settings.temperature = Some(Thousandths::read(value, 2).ok_or(
                "temperature can only be a number from 0 to 2, with at most 3 digits after the \
                 point",
            )?);
        }
        "top_p" => {
            let top_p = Thousandths::read(value, 1).filter(|top_p| *top_p > Thousandths(0));
            settings.top_p = Some(top_p.ok_or(
                "top_p can only be a number above 0 and up to 1, with at most 3 digits after the \
                 point",
            )?);
        }
        _ => {
            let top_k = whole(value).filter(|top_k| (1..=TOP_K_MAX).contains(top_k));
            settings.top_k = Some(top_k.ok_or("top_k can only be a whole number from 1 to 1000")?);
        }
    }
    Ok(())
}

/// A whole number of the file that is small and not below 0.
fn whole(value: &DeValue) -> Option<u16> {
    match value {
        DeValue::Integer(number) => u16::from_str_radix(number.as_str(), number.radix()).ok(),
        _ => None,
    }
}

/// Whether `host` is this computer. `dnsd` gives `localhost` itself, whatever the network says.
fn is_here(host: &Target) -> bool {
    match host {
        Target::Addr(addr) => addr[0] == 127,
        Target::Name(name) => name.eq_ignore_ascii_case("localhost"),
    }
}

#[cfg(test)]
mod tests {
    use sumi_proto::llm::{LIST_MAX, ModelDetails, Models, WHY_MAX};

    use super::*;

    /// One entry, `m`, with the keys `body`.
    fn entry(body: &str) -> List {
        List::parse(&format!("[model.m]\n{body}")).unwrap()
    }

    /// One good entry, `m`, but for its address.
    fn list(address: &str, plain_http: bool) -> List {
        entry(&format!(
            "kind = \"chat-completions\"\naddress = {address:?}\nmodel = \"q\"\nplace = \"My Mac\"\n\
             plain_http = {plain_http}\n"
        ))
    }

    /// A good entry of the name `name`, which may need quotes.
    fn good(name: &str) -> String {
        format!(
            "[model.{name}]\nkind = \"chat-completions\"\naddress = \"https://gpu.test/v1\"\n\
             model = \"q\"\nplace = \"The GPU\"\n"
        )
    }

    fn why<'a>(list: &'a List, name: &str) -> &'a str {
        match list.find(name) {
            Found::Bad(why) => why,
            other => panic!("{name:?}: {other:?}"),
        }
    }

    /// All that a client is told of the list, after a round trip through the message that carries
    /// it.
    fn shown(list: &List) -> Models {
        let models = Models {
            models: list.models(&Marks::default()),
            unusable: list.unusable(),
            trouble: list.trouble(),
        };
        let mut buf = vec![0; LIST_MAX];
        let n = models.encode(&mut buf).expect("a list always encodes");
        assert_eq!(Models::decode(&buf[..n]), Ok(models.clone()));
        models
    }

    fn models(list: &List) -> Vec<Model> {
        shown(list).models
    }

    fn names(list: &List) -> Vec<String> {
        models(list).into_iter().map(|m| m.name).collect()
    }

    #[test]
    fn the_file_of_the_design_is_read() {
        let list = List::parse(
            r#"default = "mac"

[model.mac]
kind = "chat-completions"
address = "http://10.0.2.2:8081/v1"
model = "Qwen3.8-27B-MLX-4bit"
place = "My Mac"
plain_http = true
"#,
        )
        .unwrap();
        let mac = Entry {
            name: "mac".into(),
            address: Url::parse("http://10.0.2.2:8081/v1/chat/completions").unwrap(),
            list: Url::parse("http://10.0.2.2:8081/v1/models").unwrap(),
            model: Some("Qwen3.8-27B-MLX-4bit".into()),
            place: "My Mac".into(),
            here: false,
            settings: Settings::default(),
            tools: false,
            called: None,
        };
        assert_eq!(list.find("mac"), Found::Good(&mac));
        assert_eq!(list.find(""), Found::Good(&mac));
        assert_eq!(list.find("Mac"), Found::None);
        let listed = models(&list);
        let mark = listed[0].mark;
        assert_eq!(
            listed,
            [Model {
                name: "mac".into(),
                place: "My Mac".into(),
                here: false,
                default: true,
                mark,
            }]
        );
    }

    #[test]
    fn an_empty_file_lists_nothing() {
        for list in [
            List::default(),
            List::parse("# none yet\n[model]\n").unwrap(),
        ] {
            assert_eq!(models(&list), []);
            assert_eq!(list.find("m"), Found::None);
            assert_eq!(list.find(""), Found::None);
        }
    }

    #[test]
    fn plain_http_is_for_this_machine_and_the_qemu_host() {
        for good in [
            "http://127.0.0.1:8081/v1",
            "http://127.9.9.9/v1",
            "http://localhost:8081/v1",
            "HTTP://LocalHost/v1",
            "http://10.0.2.2:8081/v1",
        ] {
            assert!(
                matches!(list(good, true).find("m"), Found::Good(_)),
                "{good}"
            );
            assert_eq!(
                why(&list(good, false), "m"),
                "m: an http address needs plain_http = true",
                "{good}"
            );
        }
        for bad in [
            "http://10.0.2.3/v1",
            "http://10.0.2.2.evil.test/v1",
            "http://localhost.evil.test/v1",
            "http://evil.test/v1",
            "http://evil.test/10.0.2.2",
        ] {
            for allowed in [true, false] {
                assert_eq!(
                    why(&list(bad, allowed), "m"),
                    "m: plain http is not allowed for this address",
                    "{bad}"
                );
            }
        }
        for unreadable in [
            "http://127.0.0.1@evil.test/v1",
            "http://10.0.2.2:80@evil.test/v1",
            "http://10.0.2.2\\@evil.test/v1",
            "http://127.1/v1",
            "http://010.0.2.2/v1",
            "http://10.0.2.2./v1",
            "http://[::1]/v1",
        ] {
            assert_eq!(
                why(&list(unreadable, true), "m"),
                "m: address is not an http:// or https:// address that can be used",
                "{unreadable}"
            );
        }
        for allowed in [true, false] {
            let list = list("https://evil.test/v1", allowed);
            assert!(matches!(list.find("m"), Found::Good(_)));
        }
    }

    #[test]
    fn questions_go_below_the_address() {
        for (address, path, list_path) in [
            ("https://gpu.test", "/chat/completions", "/models"),
            ("https://gpu.test/", "/chat/completions", "/models"),
            ("https://gpu.test/v1", "/v1/chat/completions", "/v1/models"),
            ("https://gpu.test/v1/", "/v1/chat/completions", "/v1/models"),
        ] {
            let list = list(address, false);
            let Found::Good(entry) = list.find("m") else {
                panic!("{address}");
            };
            assert_eq!(entry.address.path(), path);
            assert_eq!(entry.list.path(), list_path);
            assert_eq!(entry.list.host(), entry.address.host());
        }
        // What is added would be a part of these.
        for address in ["https://gpu.test/v1?a=b", "https://gpu.test/v1#a"] {
            assert_eq!(
                why(&list(address, false), "m"),
                "m: address cannot have a ? or a #"
            );
        }
        for address in [
            "",
            "gpu.test/v1",
            "ftp://gpu.test",
            "https://",
            "https:///v1",
        ] {
            assert!(matches!(list(address, false).find("m"), Found::Bad(_)));
        }
    }

    #[test]
    fn here_is_only_this_computer() {
        for (address, here) in [
            ("http://localhost/v1", true),
            ("https://LOCALHOST/v1", true),
            ("http://127.0.0.1/v1", true),
            ("https://127.255.0.1/v1", true),
            ("http://10.0.2.2/v1", false),
            ("https://gpu.test/v1", false),
            ("https://localhost.test/v1", false),
        ] {
            assert_eq!(models(&list(address, true))[0].here, here, "{address}");
        }
    }

    #[test]
    fn one_bad_entry_leaves_the_others() {
        let list = List::parse(&format!(
            "{}[model.broken]\nkind = \"chat-completions\"\n{}",
            good("zed"),
            good("alpha")
        ))
        .unwrap();
        // The file's order, not the alphabet's.
        assert_eq!(names(&list), ["zed", "alpha"]);
        assert!(matches!(list.find("alpha"), Found::Good(_)));
        assert_eq!(why(&list, "broken"), "broken: address is missing");
        assert_eq!(list.find("other"), Found::None);

        let list = List::parse(&format!("model.m = 5\n{}", good("zed"))).unwrap();
        assert_eq!(why(&list, "m"), "m: it is not a table of keys");
        assert_eq!(names(&list), ["zed"]);
    }

    #[test]
    fn what_is_wrong_with_an_entry_is_told() {
        const ALL: [(&str, &str); 4] = [
            ("kind", "\"chat-completions\""),
            ("address", "\"https://gpu.test/v1\""),
            ("model", "\"q\""),
            ("place", "\"The GPU\""),
        ];
        let with = |changed: &str, value: Option<&str>| {
            let lines = ALL.iter().filter_map(|&(key, own)| {
                let value = if key == changed { value? } else { own };
                Some(format!("{key} = {value}\n"))
            });
            entry(&lines.collect::<String>())
        };
        assert!(matches!(with("", None).find("m"), Found::Good(_)));
        for (key, _) in ALL {
            if key != "model" {
                assert_eq!(why(&with(key, None), "m"), format!("m: {key} is missing"));
                assert_eq!(
                    why(&with(key, Some("\" \"")), "m"),
                    format!("m: {key} is missing")
                );
            }
            assert_eq!(
                why(&with(key, Some("5")), "m"),
                format!("m: {key} is not a text")
            );
        }
        // The server is asked for its model then. An empty name is no way to say that.
        let list = with("model", None);
        assert!(matches!(list.find("m"), Found::Good(entry) if entry.model.is_none()));
        for empty in ["\"\"", "\" \""] {
            assert_eq!(why(&with("model", Some(empty)), "m"), "m: model is empty");
        }
        let long = format!("{:?}", "é".repeat(PLACE_MAX / 2 + 1));
        for (key, value, told) in [
            (
                "kind",
                "\"messages\"",
                "m: kind can only be chat-completions",
            ),
            ("place", long.as_str(), "m: place is longer than 64 bytes"),
            (
                "place",
                "\"a\\u001b[31m\"",
                "m: place has characters that cannot be shown",
            ),
            (
                "place",
                "\"a\"\nplain_http = 1",
                "m: plain_http is neither true nor false",
            ),
        ] {
            assert_eq!(why(&with(key, Some(value)), "m"), told);
        }
        // The limit counts bytes, and is met exactly.
        for (place, good) in [
            ("é".repeat(PLACE_MAX / 2), 1),
            ("a".repeat(PLACE_MAX), 1),
            ("a".repeat(PLACE_MAX + 1), 0),
        ] {
            let list = with("place", Some(&format!("{place:?}")));
            assert_eq!(models(&list).len(), good, "{} bytes", place.len());
        }
        // What `why` takes out of a server's words, an administrator is told of.
        for hidden in ["\u{200b}", "\u{202e}", "\u{2066}", "\u{feff}", "\u{85}"] {
            assert_eq!(
                why(&with("place", Some(&format!("\"My{hidden}Mac\""))), "m"),
                "m: place has characters that cannot be shown"
            );
        }
    }

    #[test]
    fn a_default_that_is_not_there_is_said() {
        let list = List::parse(&format!("default = \"mac\"\n{}", good("m"))).unwrap();
        assert_eq!(why(&list, ""), "the default model, mac, is not in the list");
        assert!(!models(&list)[0].default);
        // Another model can still be asked by its name.
        assert!(matches!(list.find("m"), Found::Good(_)));

        // One that cannot be used says why.
        let list = List::parse(&format!("default = \"b\"\n[model.b]\n{}", good("m"))).unwrap();
        assert_eq!(why(&list, ""), "b: kind is missing");
        assert_eq!(models(&list).iter().filter(|m| m.default).count(), 0);

        for (default, told) in [
            ("\"\"", "the default model is not in the list"),
            // Not a name, so it is not repeated.
            (
                "\"http://10.0.0.9\\u0007\"",
                "the default model is not in the list",
            ),
            ("5", "the list of models: default is not a text"),
        ] {
            let list = List::parse(&format!("default = {default}\n{}", good("m"))).unwrap();
            assert_eq!(why(&list, ""), told);
        }

        // None is named: there is none.
        let list = List::parse(&good("m")).unwrap();
        assert_eq!(list.find(""), Found::None);
        assert!(!models(&list)[0].default);
    }

    /// A good entry, `m`, with the lines `more`.
    fn with_settings(more: &str) -> List {
        List::parse(&format!("{}{more}\n{}", good("m"), good("other"))).unwrap()
    }

    fn settings(more: &str) -> Settings {
        match with_settings(more).find("m") {
            Found::Good(entry) => entry.settings,
            other => panic!("{more}: {other:?}"),
        }
    }

    #[test]
    fn settings_are_read_if_they_are_there() {
        assert_eq!(settings(""), Settings::default());
        for effort in ["none", "low", "medium"] {
            assert_eq!(
                settings(&format!("effort = \"{effort}\"")),
                Settings {
                    effort: Some(effort),
                    ..Settings::default()
                }
            );
        }
        // However it is written, a number has one form.
        for (written, thousandths) in [
            ("0", 0),
            ("0.0", 0),
            ("-0.0", 0),
            ("0.001", 1),
            ("0.8", 800),
            ("0.800", 800),
            ("8e-1", 800),
            ("1", 1000),
            ("+1.0", 1000),
            ("1.999", 1999),
            ("2", 2000),
            ("2.0", 2000),
        ] {
            let read = settings(&format!("temperature = {written}"));
            assert_eq!(
                read.temperature,
                Some(Thousandths(thousandths)),
                "{written}"
            );
            assert_eq!((read.effort, read.top_p, read.top_k), (None, None, None));
        }
        for (written, thousandths) in [("0.001", 1), ("0.95", 950), ("1", 1000), ("1.0", 1000)] {
            let read = settings(&format!("top_p = {written}"));
            assert_eq!(read.top_p, Some(Thousandths(thousandths)), "{written}");
        }
        for (written, top_k) in [("1", 1), ("20", 20), ("0x14", 20), ("1_000", 1000)] {
            let read = settings(&format!("top_k = {written}"));
            assert_eq!(read.top_k, Some(top_k), "{written}");
        }
    }

    #[test]
    fn a_wrong_setting_refuses_only_its_model() {
        const EFFORT: &str =
            "m: effort can only be none, low or medium. Leave it out for the most thinking.";
        const TEMPERATURE: &str = "m: temperature can only be a number from 0 to 2, with at most 3 \
                                   digits after the point";
        const TOP_P: &str = "m: top_p can only be a number above 0 and up to 1, with at most 3 \
                             digits after the point";
        const TOP_K: &str = "m: top_k can only be a whole number from 1 to 1000";
        for (key, told, values) in [
            (
                "effort",
                EFFORT,
                &[
                    "\"high\"",
                    "\"xhigh\"",
                    "\"\"",
                    "\"Low\"",
                    "\" low\"",
                    "1",
                    "true",
                ][..],
            ),
            (
                "temperature",
                TEMPERATURE,
                &[
                    "-0.001",
                    "-1",
                    "2.001",
                    "3",
                    "0.0001",
                    "0.8001",
                    "\"0.8\"",
                    "true",
                    "[0.8]",
                    "nan",
                    "inf",
                    "-inf",
                    "1e400",
                    "99999999999999999999",
                ],
            ),
            (
                "top_p",
                TOP_P,
                &[
                    "0", "0.0", "0.0001", "-0.5", "1.001", "2", "\"0.5\"", "nan", "inf",
                ],
            ),
            (
                "top_k",
                TOP_K,
                &[
                    "0",
                    "-1",
                    "1001",
                    "65537",
                    "20.0",
                    "\"20\"",
                    "false",
                    "{ a = 1 }",
                ],
            ),
        ] {
            for value in values {
                let list = with_settings(&format!("{key} = {value}"));
                assert_eq!(why(&list, "m"), told, "{key} = {value}");
                assert_eq!(names(&list), ["other"], "{key} = {value}");
                // In the list, beside the entry that it is about.
                let shown = shown(&list);
                assert_eq!((&*shown.unusable[0].why, shown.trouble), (told, None));
            }
        }
    }

    /// `tools` and `called` of the entry `m` with the lines `more`, and of the one beside it, as a
    /// client is told them.
    fn details(more: &str) -> Vec<Details> {
        let details = ModelDetails(with_settings(more).details());
        let mut buf = vec![0; LIST_MAX];
        let n = details.encode(&mut buf).expect("details always encode");
        assert_eq!(ModelDetails::decode(&buf[..n]), Ok(details.clone()));
        details.0
    }

    #[test]
    fn tools_and_called_are_read() {
        let detail = |name: &str, tools, called: Option<&str>| Details {
            name: name.into(),
            tools,
            called: called.map(str::to_owned),
        };
        let longest = "\u{1f58b}".repeat(CALLED_MAX);
        for (more, tools, called) in [
            ("", false, None),
            ("tools = false", false, None),
            ("tools = true", true, None),
            ("called = \"Qwen3.8 27B\"", false, Some("Qwen3.8 27B")),
            ("tools = true\ncalled = 'é'", true, Some("é")),
            (&format!("called = \"{longest}\""), false, Some(&longest)),
        ] {
            assert_eq!(
                details(more),
                [detail("m", tools, called), detail("other", false, None)],
                "{more}"
            );
            // They are no settings: the request is the same with them.
            assert_eq!(settings(more), Settings::default());
        }
    }

    /// The list that `cargo xtask kura-image --run` writes on a new disk, as it stands in the source. A mistake
    /// in it would leave the disk without a model.
    #[test]
    fn the_model_of_a_new_run_disk_has_tools() {
        let source = include_str!("../../../xtask/src/kura.rs");
        let (_, text) = source.split_once("const MODELS: &str = \"\\\n").unwrap();
        let text = text.split_once("\n\";\n").unwrap().0.replace("\\\"", "\"");
        let list = List::parse(&text).unwrap();
        let shown = shown(&list);
        assert!(
            shown.unusable.is_empty() && shown.trouble.is_none(),
            "{shown:?}"
        );
        let Found::Good(mac) = list.find("") else {
            panic!("{:?}", list.find(""))
        };
        assert_eq!((&*mac.name, &*mac.place), ("mac", "My Mac"));
        assert!(mac.tools);
        assert_eq!(mac.called.as_deref(), Some("Qwen3.8 27B"));
        assert_eq!(mac.settings.effort, Some("medium"));
    }

    #[test]
    fn tools_with_a_word_refuses_only_that_entry() {
        const TOOLS: &str = "m: tools is neither true nor false";
        const UNSEEN: &str = "m: called has characters that cannot be shown";
        let long = format!("called = \"{}\"", "a".repeat(CALLED_MAX + 1));
        for (more, told) in [
            ("tools = \"true\"", TOOLS),
            ("tools = \"yes\"", TOOLS),
            ("tools = 1", TOOLS),
            ("called = 5", "m: called is not a text"),
            ("called = \"\"", "m: called is empty"),
            ("called = \" \"", "m: called is empty"),
            (&long, "m: called is longer than 64 letters"),
            ("called = \"a\\u001b[31m\"", UNSEEN),
            ("called = \"a\\nb\"", UNSEEN),
            ("called = \"a\u{202e}b\"", UNSEEN),
        ] {
            let list = with_settings(more);
            assert_eq!(why(&list, "m"), told, "{more}");
            assert_eq!(names(&list), ["other"], "{more}");
            // Only what can be asked has details.
            let details = details(more);
            assert_eq!((details.len(), &*details[0].name), (1, "other"));
        }
    }

    #[test]
    fn a_number_prints_as_it_was_written() {
        for thousandths in 0..=2000 {
            let whole = format!("{}.{:03}", thousandths / 1000, thousandths % 1000);
            let short = whole.trim_end_matches('0');
            // `1.0`, not `1.`
            let short = if short.ends_with('.') {
                format!("{short}0")
            } else {
                short.into()
            };
            let number = settings(&format!("temperature = {whole}")).temperature;
            let number = serde_json::Value::from(number.unwrap().number());
            assert_eq!(number.to_string(), short);
        }
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let list = entry("kind = \"chat-completions\"\napi_key = \"sk-secret\"\n");
        assert_eq!(why(&list, "m"), "m: line 3 has a key that is not known");
        assert_eq!(names(&list), Vec::<String>::new());
        for text in [
            format!("api_key = \"sk-secret\"\n{}", good("m")),
            format!("[models.m]\n{}", good("m")),
        ] {
            assert_eq!(
                List::parse(&text),
                Err("the list of models has a key that is not known, in line 1".into())
            );
        }
    }

    #[test]
    fn names_are_small_letters_digits_and_hyphens() {
        let longest = "a".repeat(NAME_MAX);
        for name in ["m", "qwen-3", "7b", &longest] {
            let list = List::parse(&good(name)).unwrap();
            assert_eq!(names(&list), [name]);
        }
        let too_long = "a".repeat(NAME_MAX + 1);
        for name in ["", "Mac", "my mac", "a.b", "a_b", "é", "\u{7}", &too_long] {
            // TOML's own form of the text, which `{:?}` is but for control characters.
            let quoted = format!("\"{}\"", name.replace('\u{7}', "\\u0007"));
            let list = List::parse(&format!("{}{}", good("m"), good(&quoted))).unwrap();
            assert_eq!(names(&list), ["m"], "{name:?}");
            let told = "the list of models, line 6: a model's name is 1 to 32 small letters, \
                        digits and hyphens";
            if name.is_empty() {
                // An empty name asks for the default.
                assert_eq!(list.find(name), Found::None);
            } else {
                assert_eq!(why(&list, name), told, "{name:?}");
            }
            let text = format!("default = {quoted}\n{}", good(&quoted));
            assert_eq!(
                why(&List::parse(&text).unwrap(), ""),
                told.replace('6', "2"),
                "{name:?}"
            );
        }
    }

    #[test]
    fn at_most_so_many_models() {
        let mut text: String = (0..MODELS_MAX).map(|i| good(&format!("m{i}"))).collect();
        text.insert_str(0, "[model.bad]\n");
        assert_eq!(names(&List::parse(&text).unwrap()).len(), MODELS_MAX);
        text.push_str(&good("more"));
        let list = List::parse(&text).unwrap();
        assert_eq!(names(&list).len(), MODELS_MAX);
        assert_eq!(why(&list, "more"), "more: only 32 models can be listed");
    }

    #[test]
    fn a_file_that_cannot_be_read_says_where() {
        let twice = format!("{}{}", good("m"), good("m"));
        for (text, told) in [
            ("a = \"b", "the list of models cannot be read at line 1"),
            (
                "\n[model.m]\naddress = http://10.0.0.9/v1\n",
                "the list of models cannot be read at line 3",
            ),
            // One name twice: which of the two is meant cannot be told.
            (&twice, "the list of models cannot be read at line 6"),
            ("model = 5", "the list of models: model is not a table"),
            ("[[model]]", "the list of models: model is not a table"),
            (
                &"#".repeat(FILE_MAX + 1),
                "the list of models is longer than 64 KiB",
            ),
        ] {
            assert_eq!(List::parse(text), Err(told.into()));
        }
        assert!(List::parse(&"#".repeat(FILE_MAX)).is_ok());
    }

    /// Damaged files never panic, and whatever is told fits its message and quotes nothing.
    #[test]
    fn damaged_files_are_only_refused() {
        let text = format!(
            "default = \"m\"\n{}plain_http = false\neffort = \"low\"\ntemperature = 0.8\n\
             top_p = 0.95\ntop_k = 20\ntools = true\ncalled = \"Q\"\n{}",
            good("m"),
            good("n")
        );
        let check = |text: &str| {
            let told = |why: &str| {
                assert!(why.len() <= WHY_MAX && !why.contains(char::is_control));
                assert!(!why.contains("gpu"), "{why}");
            };
            match List::parse(text) {
                Err(why) => told(&why),
                Ok(list) => {
                    let shown = shown(&list);
                    shown.unusable.iter().for_each(|bad| told(&bad.why));
                    shown.trouble.iter().for_each(|why| told(why));
                    for name in ["", "m", "n"] {
                        if let Found::Bad(why) = list.find(name) {
                            told(why);
                        }
                    }
                }
            }
        };
        for at in 0..text.len() {
            check(&text[..at]);
            check(&text[at..]);
            for by in ["\"", "[", "]", "=", "\n", ".", "\u{0}", "é", "#", "{"] {
                check(&format!("{}{by}{}", &text[..at], &text[at + 1..]));
            }
        }
    }
}
