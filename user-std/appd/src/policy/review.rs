//! Text supplied by the app belongs only to the scopes under review.
//! The protected display labels the actual rights independently.
use super::{Rights, Scope};
use std::collections::BTreeMap;

pub fn explanation(missing: &Rights, declared: &BTreeMap<String, String>) -> Option<String> {
    let parts = missing
        .iter()
        .map(|scope| {
            declared
                .get(match scope {
                    Scope::Overlay => "overlay",
                    Scope::Desktop => "desktop",
                    Scope::Geometry(None) => "geometry",
                    _ => return None,
                })
                .map(String::as_str)
        })
        .collect::<Option<Vec<_>>>()?;
    // Manifest limits apply per declaration. The wire allows 512 bytes
    // total, including separators. Keep a share for every explanation.
    const SEP: &str = " · ";
    const LIMIT: usize = 512;
    if parts.is_empty() {
        return None;
    }
    let text = parts.join(SEP);
    if text.len() <= LIMIT {
        return Some(text);
    }
    let share = (LIMIT - SEP.len() * (parts.len() - 1)) / parts.len();
    let mut text = String::with_capacity(LIMIT);
    for (index, part) in parts.iter().enumerate() {
        if index != 0 {
            text.push_str(SEP);
        }
        if part.len() > share {
            let end = part.floor_char_boundary(share - '…'.len_utf8());
            text.push_str(&part[..end]);
            text.push('…');
        } else {
            text.push_str(part);
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::app::consent::{GEOMETRY, MAX, OVERLAY, Review, Token};

    #[test]
    fn grouped_reasons_fit_the_wire_and_exclude_remembered_grants() {
        let options = BTreeMap::from([
            ("overlay".to_owned(), "雪".repeat(170)),
            ("geometry".to_owned(), "Find windows".to_owned()),
            ("desktop".to_owned(), "Unused".to_owned()),
        ]);
        let geometry = Rights::from([Scope::Geometry(None)]);
        assert_eq!(explanation(&geometry, &options).unwrap(), "Find windows");
        assert_eq!(explanation(&geometry, &BTreeMap::new()), None);
        let mut grouped = geometry;
        grouped.insert(Scope::Overlay);
        let text = explanation(&grouped, &options).unwrap();
        assert!(!text.contains("Unused") && text.contains('雪') && text.ends_with("Find windows"));
        let review = Review {
            token: Token {
                session: 2,
                number: 1,
            },
            rights: OVERLAY | GEOMETRY,
            system: false,
            code: [2; 32],
            name: "Snow",
            id: "org.sumi.snow",
            explanation: &text,
        };
        let mut packet = [0; MAX];
        let n = review.encode(&mut packet).unwrap();
        assert_eq!(Review::decode(&packet[..n]).unwrap(), review);
    }
}
