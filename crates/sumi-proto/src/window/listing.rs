//! The windows of one person, for the session broker. A bound lease asks on
//! its own admission connection. It gets one answer and no later events.
use super::{Field, desktop::WINDOWS, require, title_char};
use crate::header::{Reader, Writer};
use crate::{HEADER_LEN, Header, OK, Status};
use alloc::{string::String, vec, vec::Vec};

/// The request is a [`Binding`](super::admission::Binding) alone, 52 bytes.
pub const LIST: u32 = 0x1328;
/// The longest answer.
pub const SIZE: usize = HEADER_LEN + 1 + WINDOWS * (8 + 2 + super::MAX_TITLE_BYTES + 2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The window's id, which is the launch number of its lease.
    pub launch: u64,
    /// Text from the program that owns the window. At most
    /// [`MAX_TITLE_BYTES`](super::MAX_TITLE_BYTES), and only [`title_char`]s.
    pub title: String,
    pub minimized: bool,
    /// The window belongs to the desktop that the person looks at. It can
    /// still be minimised, or covered by another window.
    pub here: bool,
}

fn valid(rows: &[Row]) -> bool {
    rows.len() <= WINDOWS
        && rows.iter().enumerate().all(|(i, r)| {
            r.launch != 0
                && r.title.chars().all(title_char)
                && rows[..i].iter().all(|a| a.launch != r.launch)
        })
}

/// Writes the answer with the header `h` to `out`, in place of what was there.
/// After an error `out` is empty.
pub fn encode(h: &Header, rows: &[Row], out: &mut Vec<u8>) -> Result<(), Status> {
    out.clear();
    require(h.ordinal == LIST && h.status == OK && h.flags == 0 && valid(rows))?;
    let mut bytes = vec![0; SIZE];
    let mut w = Writer::new(&mut bytes);
    w.header(h)?;
    w.u8(rows.len() as u8)?;
    for r in rows {
        w.u64(r.launch)?;
        r.title.put(&mut w)?;
        w.bool(r.minimized)?;
        w.bool(r.here)?;
    }
    let n = w.len();
    bytes.truncate(n);
    *out = bytes;
    Ok(())
}

/// The rows of a whole answer, or the status of a refusal. `UNAVAILABLE` says
/// not now: the desktop is not on the screen, or the asker is not in front.
pub fn decode(b: &[u8]) -> Result<Vec<Row>, Status> {
    let mut r = Reader::new(b);
    let h = r.header()?;
    require(h.ordinal == LIST && h.flags == 0)?;
    if h.status != OK {
        r.end()?;
        return Err(h.status);
    }
    let n = usize::from(r.u8()?);
    let mut rows = Vec::with_capacity(n);
    for _ in 0..n {
        rows.push(Row {
            launch: r.u64()?,
            title: String::get(&mut r)?,
            minimized: r.bool()?,
            here: r.bool()?,
        });
    }
    r.end()?;
    require(valid(&rows))?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BAD_MESSAGE;
    use crate::window::{MAX_TITLE_BYTES, admission::Binding};

    fn row(launch: u64) -> Row {
        Row {
            launch,
            title: "notes.txt - Edit".into(),
            minimized: false,
            here: true,
        }
    }
    fn header() -> Header {
        Header {
            txid: 7,
            ..Header::new(LIST)
        }
    }

    #[test]
    fn a_listing_decodes_back() {
        let mut b = vec![1; 3];
        for rows in [
            vec![],
            vec![
                row(4),
                Row {
                    title: "".into(),
                    minimized: true,
                    ..row(1 << 42)
                },
                Row {
                    title: "\u{e9}".repeat(MAX_TITLE_BYTES / 2),
                    here: false,
                    ..row(5)
                },
            ],
        ] {
            encode(&header(), &rows, &mut b).unwrap();
            assert_eq!(Header::decode(&b), Ok(header()));
            assert_eq!(decode(&b), Ok(rows));
            for n in 0..b.len() {
                assert_eq!(decode(&b[..n]), Err(BAD_MESSAGE));
            }
            b.push(0);
            assert_eq!(decode(&b), Err(BAD_MESSAGE));
        }
        let request = Binding::default().encode(header());
        assert_eq!(request.len(), 52);
        assert_eq!(decode(&request), Err(BAD_MESSAGE));
    }

    #[test]
    fn nine_rows_are_refused() {
        let mut rows: Vec<Row> = (1..=9)
            .map(|launch| Row {
                title: "z".repeat(MAX_TITLE_BYTES),
                ..row(launch)
            })
            .collect();
        let mut b = vec![1; 3];
        assert_eq!(encode(&header(), &rows, &mut b), Err(BAD_MESSAGE));
        assert!(b.is_empty());
        let nine = rows.pop().unwrap();
        encode(&header(), &rows, &mut b).unwrap();
        assert_eq!(b.len(), SIZE);
        assert_eq!(decode(&b), Ok(rows));
        // A ninth on the wire.
        let mut one = Vec::new();
        encode(&header(), &[nine], &mut one).unwrap();
        b.extend_from_slice(&one[HEADER_LEN + 1..]);
        b[HEADER_LEN] = 9;
        assert_eq!(decode(&b), Err(BAD_MESSAGE));
    }

    #[test]
    fn a_row_that_windowd_never_makes_is_refused() {
        let mut b = Vec::new();
        for bad in [
            row(0),
            Row {
                title: "z".repeat(MAX_TITLE_BYTES + 1),
                ..row(1)
            },
            Row {
                title: "a\nb".into(),
                ..row(1)
            },
            Row {
                title: "a\u{202e}b".into(),
                ..row(1)
            },
        ] {
            assert_eq!(encode(&header(), &[bad], &mut b), Err(BAD_MESSAGE));
        }
        assert_eq!(
            encode(&header(), &[row(1), row(1)], &mut b),
            Err(BAD_MESSAGE)
        );

        encode(&header(), &[row(1), row(2)], &mut b).unwrap();
        let second = HEADER_LEN + 1 + (b.len() - HEADER_LEN - 1) / 2;
        // The id of the first row again, a line break, and a flag that is neither.
        for (at, v) in [(second, 1), (second + 10, b'\n'), (b.len() - 1, 2)] {
            let mut bad = b.clone();
            bad[at] = v;
            assert_eq!(decode(&bad), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn another_message_is_no_empty_list() {
        let mut b = Vec::new();
        let good = header();
        for h in [
            good.reply(crate::UNAVAILABLE),
            Header { flags: 1, ..good },
            Header {
                ordinal: LIST - 1,
                ..good
            },
        ] {
            assert_eq!(encode(&h, &[], &mut b), Err(BAD_MESSAGE));
            encode(&good, &[], &mut b).unwrap();
            h.encode(&mut b).unwrap();
            assert_eq!(decode(&b), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn a_refusal_gives_its_status() {
        let mut b = [0; HEADER_LEN];
        for e in [crate::UNAVAILABLE, crate::ACCESS_DENIED, crate::NOT_FOUND] {
            header().reply(e).encode(&mut b).unwrap();
            assert_eq!(decode(&b), Err(e));
            for h in [
                Header {
                    flags: 1,
                    ..header().reply(e)
                },
                Header {
                    ordinal: LIST - 1,
                    ..header().reply(e)
                },
            ] {
                h.encode(&mut b).unwrap();
                assert_eq!(decode(&b), Err(BAD_MESSAGE));
            }
        }
        // A list without its body.
        header().encode(&mut b).unwrap();
        assert_eq!(decode(&b), Err(BAD_MESSAGE));
    }
}
