//! Both terminal and batch clients use the same pinned source and plan.
use super::*;
use crate::browser;
use sumi_proto::{
    self as p, Status,
    kura::recovery::{Report, UNCHANGED},
};
use sumi_recovery::{
    Effect, Item, Member, Recovery, Walk,
    guest::{Connection, Review, connect},
    text::{Display, name as display_name, timestamp},
};
type Api = Recovery<Connection>;
fn status(s: Status) -> u8 {
    match s {
        p::NOT_FOUND => 3,
        s if s == p::from_error(sumi_abi::Error::Busy) => 4,
        p::BUSY | p::EXISTS | p::NOT_EMPTY | p::NOT_DIR => 4,
        p::NO_SPACE => 5,
        p::UNSUPPORTED | p::CROSS_DEVICE => 6,
        p::BAD_PATH => 2,
        p::CANCELLED => 130,
        s if s == p::from_error(sumi_abi::Error::AccessDenied) => 3,
        _ => 7,
    }
}
fn digest(d: [u8; 32]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}
fn meta(i: Item) -> String {
    format!(
        ",\"kind\":{},\"size\":{},\"mtime\":{},\"mode\":{},\"uid\":{},\"gid\":{}",
        quote(if i.directory { "folder" } else { "file" }),
        number((!i.directory).then_some(i.size)),
        number(Some(i.mtime)),
        i.mode,
        i.uid,
        i.gid
    )
}
fn size(i: Item) -> String {
    if i.directory {
        "folder".into()
    } else {
        format!("{} B", i.size)
    }
}
impl<W: Write> Output<W> {
    fn list(&mut self, api: &mut Api, path: &str) -> R<()> {
        let mut first = true;
        loop {
            let found = api.history().map_err(status)?;
            if first {
                first = false;
                let (state, details, human) = if let Some(i) = api.live {
                    (
                        "present",
                        meta(i),
                        format!("{}  {}", timestamp(Some(i.mtime)), size(i)),
                    )
                } else {
                    ("deleted", String::new(), "Deleted".into())
                };
                self.row(
                    "current",
                    format!(
                        ",\"path\":{},\"state\":{}{details}",
                        quote(path),
                        quote(state)
                    ),
                    format!("CURRENT  {human}  {}", display_name(path)),
                )?;
            }
            if !found {
                break;
            }
            let group = api.groups.last().ok_or(7u8)?;
            let m = group.last().ok_or(7u8)?;
            let fields = format!(
                concat!(
                    ",\"id\":{},\"group\":{},\"number\":{},\"time\":{},",
                    "\"label\":{},\"cut\":{},\"snapshot_kind\":{}{}"
                ),
                identifier(Some(m.id)),
                identifier(Some(group[0].id)),
                number(Some(m.number)),
                number(m.time),
                quote(&m.label),
                number(Some(m.cut)),
                m.kind,
                meta(m.item)
            );
            self.row(
                "version",
                fields,
                format!(
                    "{}  #{}  {}  {}  {}",
                    hex(m.id),
                    m.number,
                    timestamp(m.time),
                    size(m.item),
                    display_name(&m.label)
                ),
            )?;
        }
        Ok(())
    }
    fn display(&mut self, d: Display, comparison: bool) -> R<()> {
        let kind = if comparison {
            "hunk"
        } else if d.binary {
            "hex"
        } else {
            "text"
        };
        let direction = if comparison {
            "saved_to_current"
        } else {
            "saved"
        };
        for (n, line) in d.lines.iter().enumerate() {
            let fields = format!(
                concat!(
                    ",\"data\":{},\"direction\":{},\"line\":{},",
                    "\"offset\":{},\"next\":{},\"complete\":{}"
                ),
                quote(line),
                quote(direction),
                n,
                number((!comparison && d.binary).then_some(n as u64 * 16)),
                number((!comparison && !d.complete).then_some(d.next)),
                d.complete
            );
            self.row(kind, fields, line.clone())?;
        }
        if comparison && !d.complete {
            return Err(6);
        }
        if !comparison && !d.complete && !self.json {
            self.row(kind, String::new(), format!("More at byte {}", d.next))?
        }
        Ok(())
    }
    fn preview(&mut self, api: &mut Api, m: &Member) -> R<()> {
        self.row(
            "entry",
            format!(
                ",\"path\":\"\",\"id\":{}{}",
                identifier(Some(m.id)),
                meta(m.item)
            ),
            format!(
                "#{}  {}  {}  mode {:o}",
                m.number,
                timestamp(m.time),
                size(m.item),
                m.item.mode
            ),
        )?;
        if !m.item.directory {
            return self.display(api.preview("", m.item, 0).map_err(status)?, false);
        }
        let mut cursor = 0;
        loop {
            let page = api.children("", false, cursor).map_err(status)?;
            for (name, i) in page.entries {
                self.row(
                    "entry",
                    format!(",\"path\":{}{}", quote(&name), meta(i)),
                    format!("{}  {}  {:o}", display_name(&name), size(i), i.mode),
                )?;
            }
            if page.next == 0 {
                break;
            }
            if page.next == cursor {
                return Err(7);
            }
            cursor = page.next;
        }
        Ok(())
    }
    fn effect(&mut self, e: &Effect) -> R<()> {
        let (exact, merge) = (e.action(false), e.action(true));
        let why = if e.blocked {
            "type_conflict_above"
        } else if e.content_changed {
            "content"
        } else {
            match e.change {
                sumi_recovery::Change::Added => "saved_only",
                sumi_recovery::Change::Removed => "live_only",
                sumi_recovery::Change::Type => "type",
                sumi_recovery::Change::Modified => "metadata_or_children",
                sumi_recovery::Change::Same => "same",
            }
        };
        self.row(
            "effect",
            format!(
                ",\"path\":{},\"replace\":{},\"merge\":{},\"conflict\":{},\"reason\":{}",
                quote(&e.path),
                quote(exact),
                quote(merge),
                merge.contains("conflict") || e.blocked,
                quote(why)
            ),
            format!(
                "{}   {exact} / {merge}",
                display_name(if e.path.is_empty() { "." } else { &e.path })
            ),
        )
    }
    fn diff(&mut self, api: &mut Api, m: &Member) -> R<()> {
        let folder = m.item.directory || api.live.is_some_and(|x| x.directory);
        let modes = [EXACT, COMBINE];
        let read_hashes = |api: &Api| {
            modes.map(|mode| {
                if mode == COMBINE && !folder {
                    None
                } else {
                    api.plan("", mode, None, false)
                        .ok()
                        .map(|p| digest(p.report.digest))
                }
            })
        };
        let start = read_hashes(api);
        let live = api.stat("", true).map_err(status)?;
        if live != api.live {
            return Err(4);
        }
        if folder {
            let mut w = Walk::new("", Some(m.item), live);
            while w.advance(api).map_err(status)? {}
            if !self.json {
                self.row(
                    "header",
                    String::new(),
                    "Path   Exact restore / Merge".into(),
                )?
            }
            for e in w.effects {
                self.effect(&e)?
            }
        } else {
            self.display(api.diff("", m.item, live).map_err(status)?, true)?
        }
        if api.stat("", true).map_err(status)? != live {
            return Err(4);
        }
        let after = read_hashes(api);
        if after != start {
            return Err(4);
        }
        self.hashes = after;
        Ok(())
    }
    fn result(&mut self, r: &Report, lookup: bool) -> R<()> {
        let state = match r.phase {
            1 => "saved_only",
            AS_COPY => "copied",
            EXACT => "replaced",
            COMBINE => "merged",
            UNCHANGED => "unchanged",
            _ => return Err(7),
        };
        let mut human = format!("{state}  {}", display_name(&r.destination));
        if r.phase != UNCHANGED {
            self.op = Some(r.op);
            human += &format!("  op {}", hex(r.op))
        }
        if r.undo != [0; 16] {
            human += &format!(
                "  undo {}  #{}  {}  manual charge {} bytes",
                hex(r.undo),
                r.number,
                timestamp((r.time != 0).then_some(r.time)),
                r.charge
            )
        }
        if r.skipped != 0 {
            human += &format!("  skipped {}", r.skipped)
        }
        let changes = if lookup {
            "null".into()
        } else {
            format!(
                "{{\"created\":{},\"removed\":{},\"bytes\":{}}}",
                r.created,
                r.removed,
                number(Some(r.bytes))
            )
        };
        let fields = format!(
            concat!(
                ",\"operation\":{},\"state\":{},\"destination\":{},",
                "\"commit\":{},\"undo\":{},\"undo_number\":{},\"time\":{},",
                "\"changes\":{},\"skipped\":{},\"manual_charge\":{}"
            ),
            identifier(self.op),
            quote(state),
            quote(&r.destination),
            number((r.commit != 0).then_some(r.commit)),
            identifier(Some(r.undo)),
            number((r.number != 0).then_some(r.number)),
            number((r.time != 0).then_some(r.time)),
            changes,
            if lookup {
                "null".into()
            } else {
                r.skipped.to_string()
            },
            number(Some(r.charge))
        );
        self.row("outcome", fields, human)?;
        if r.phase == 1 {
            return Err(7);
        }
        Ok(())
    }
    fn apply(&mut self, api: &Api, review: Review) -> R<()> {
        let r = &review.prepared.report;
        if r.phase == UNCHANGED {
            for e in &review.effects {
                if review.mode == COMBINE
                    && (e.content_changed || e.change == sumi_recovery::Change::Type)
                {
                    self.effect(e)?;
                }
            }
            return self.result(r, false);
        }
        if review.mode == COMBINE {
            for e in &review.effects {
                if e.content_changed || e.change == sumi_recovery::Change::Type {
                    self.effect(e)?;
                }
            }
        }
        self.out.flush().map_err(|_| 7)?;
        let op = r.op;
        let source = if review.child.is_empty() {
            api.transport.absolute.clone()
        } else {
            sumi_recovery::below(&api.transport.absolute, &review.child)
        };
        writeln!(io::stderr(), "kura restore operation {}", hex(op)).map_err(|_| 7)?;
        self.op = Some(op);
        match api.commit(review.prepared, true, true) {
            Ok(r) => self.result(&r, false),
            Err(p::UNAVAILABLE | p::BAD_MESSAGE | p::IO) => {
                match connect(&source).and_then(|a| a.result(op)) {
                    Ok(r) => self.result(&r, true),
                    Err(_) => Err(8),
                }
            }
            Err(e) => Err(status(e)),
        }
    }
}
pub(super) fn execute<W: Write>(o: &mut Output<W>, a: Args, terminal: bool) -> R<()> {
    if a.action == Action::Browser {
        if let Some((api, r)) = browser::run(a.path).map_err(status)? {
            return o.apply(&api, r);
        }
        return Ok(());
    }
    let mut api = connect(&a.path).map_err(status)?;
    if a.action == Action::List {
        return o.list(&mut api, &a.path);
    }
    let id = a.id.ok_or(2u8)?;
    if a.action == Action::Result {
        o.op = Some(id);
        return o.result(&api.result(id).map_err(status)?, true);
    }
    let m = api.select(id).map_err(status)?;
    match a.action {
        Action::Preview => o.preview(&mut api, &m),
        Action::Diff => o.diff(&mut api, &m),
        Action::Write(mode) => {
            let mut plan = api
                .review("", mode, a.to.as_deref(), false, vec![])
                .map_err(status)?;
            let report = &plan.prepared.report;
            if a.expect.is_some_and(|v| v != digest(report.digest)) {
                return Err(4);
            }
            if !a.yes && report.phase != UNCHANGED {
                if terminal && !a.json {
                    browser::approve(&mut plan, &m).map_err(status)?
                } else if mode != AS_COPY || report.missing != 0 {
                    return Err(2);
                }
            }
            o.apply(&api, plan)
        }
        _ => Err(2),
    }
}
