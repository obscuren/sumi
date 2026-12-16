//! Per-account handler preferences carry no file access or launch grants.
//! Re-resolve the exact generation in the authenticated registry on every use.
use crate::policy::store::publish;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};
use sumi_bundle::code::Digest;
const NAME: &str = "handlers";
const LIMIT: usize = 64;
type Table = BTreeMap<Digest, Digest>;

fn load(dir: &Path, uid: u32) -> io::Result<Table> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let f = match File::open(dir.join(NAME)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Table::new()),
        r => r?,
    };
    let mut b = Vec::new();
    f.take((41 + LIMIT * 64) as u64).read_to_end(&mut b)?;
    if b.len() < 40 || !(b.len() - 40).is_multiple_of(64) {
        return Err(bad());
    }
    let (data, hash) = b.split_at(b.len() - 32);
    if &data[..4] != b"SAH1"
        || data[4..8] != uid.to_le_bytes()
        || blake3::hash(data).as_bytes() != hash
    {
        return Err(bad());
    }
    let mut table = Table::new();
    for row in data[8..].as_chunks::<64>().0 {
        if table
            .insert(row[..32].try_into().unwrap(), row[32..].try_into().unwrap())
            .is_some()
        {
            return Err(bad());
        }
    }
    Ok(table)
}
fn key(mime: &str) -> io::Result<Digest> {
    if !sumi_exchange::association::valid(mime) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(*blake3::hash(mime.as_bytes()).as_bytes())
}
pub fn get(dir: &Path, uid: u32, mime: &str) -> io::Result<Option<Digest>> {
    Ok(load(dir, uid)?.get(&key(mime)?).copied())
}
pub fn update(dir: &Path, uid: u32, mime: &str, id: Option<Digest>) -> io::Result<()> {
    let mut table = load(dir, uid)?;
    let k = key(mime)?;
    if let Some(id) = id {
        table.insert(k, id);
    } else {
        table.remove(&k);
    }
    if table.len() > LIMIT {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut b = b"SAH1".to_vec();
    b.extend(uid.to_le_bytes());
    for (k, v) in table {
        b.extend(k);
        b.extend(v);
    }
    b.extend(blake3::hash(&b).as_bytes());
    publish(dir, NAME, "handlers.new", &b)
}
#[test]
fn preferences_are_per_account_bounded_and_fail_closed() {
    let dir = std::env::temp_dir().join(format!("sumi-handlers-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mime = "text/plain";
    assert_eq!(get(&dir, 7, mime).unwrap(), None);
    update(&dir, 7, mime, Some([3; 32])).unwrap();
    assert_eq!(get(&dir, 7, mime).unwrap(), Some([3; 32]));
    assert!(get(&dir, 8, mime).is_err());
    update(&dir, 7, mime, None).unwrap();
    assert_eq!(get(&dir, 7, mime).unwrap(), None);
    for n in 0..LIMIT {
        update(&dir, 7, &format!("text/t{n}"), Some([4; 32])).unwrap();
    }
    assert!(update(&dir, 7, mime, Some([5; 32])).is_err());
    assert_eq!(get(&dir, 7, "text/t0").unwrap(), Some([4; 32]));
    std::fs::write(dir.join(NAME), [0; 40]).unwrap();
    assert!(get(&dir, 7, mime).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
