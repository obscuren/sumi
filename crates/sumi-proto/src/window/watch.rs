//! One protected operation on a single pair of live admissions.
use super::*;
pub const FEATURE_WATCH: u64 = 512;
// Only the admitted requester receives this event. A withdrawal has
// zero operation and target. The epoch is unrelated to input serials.
message!(WatchChanged,0x1224,true,0,{epoch:u64,operation:u8,target:u64},v=>v.epoch!=0&&matches!((v.operation,v.target),(0,0)|(CAPTURE|AUTOMATE,1..)));
pub const CAPTURE: u8 = 1;
pub const AUTOMATE: u8 = 2;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watch {
    pub operation: u8,
    pub generation: u64,
    pub owner: u64,
    pub target: u64,
}
impl Watch {
    fn valid(self) -> bool {
        matches!(self.operation, CAPTURE | AUTOMATE)
            && self.generation != 0
            && self.owner != 0
            && self.target != 0
            && self.owner != self.target
    }
}
impl Field for Watch {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require(self.valid())?;
        w.u8(self.operation)?;
        w.u64(self.generation)?;
        w.u64(self.owner)?;
        w.u64(self.target)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let v = Self {
            operation: r.u8()?,
            generation: r.u64()?,
            owner: r.u64()?,
            target: r.u64()?,
        };
        require(v.valid())?;
        Ok(v)
    }
}
impl Field for Option<Watch> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.is_some().put(w)?;
        if let Some(q) = self {
            q.put(w)?
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        bool::get(r)?.then(|| Watch::get(r)).transpose()
    }
}
fn label(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
}
message!(ReviewWatch,0x845,false,0,{session:u64,number:u64,watch:Watch,requester:String,destination:String},v=>v.session!=0&&v.number!=0&&label(&v.requester)&&label(&v.destination));
// Client operations are bound to a single approved epoch. A zero revision
// starts a read. Later tiles must match the initial commit.
message!(ReadTile,0x1220,false,0,{epoch:u64,target:u64,revision:u64,x:u32,y:u32,w:u32,h:u32},v=>v.epoch!=0&&v.target!=0&&valid_size(v.w,v.h)&&v.w.checked_mul(v.h).is_some_and(|n|n<=1024));
impl Field for Vec<u32> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require((1..=1024).contains(&self.len()))?;
        w.u16(self.len() as u16)?;
        for &v in self {
            w.u32(v)?
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let n = r.u16()?;
        require((1..=1024).contains(&n))?;
        (0..n).map(|_| r.u32()).collect()
    }
}
message!(Tile,0x1220,false,0,{revision:u64,pixels:Vec<u32>},v=>v.revision!=0);
message!(Perform,0x1221,false,0,{epoch:u64,target:u64,command:u32},v=>v.epoch!=0&&v.target!=0&&v.command!=0);
message!(Synthetic,0x1222,true,0,{epoch:u64,owner:u64,command:u32},v=>v.epoch!=0&&v.owner!=0&&v.command!=0);
message!(PermitCommand,0x1223,false,0,{command:u32},_v=>true);
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_operation_and_admission_pair_required() {
        let mut q = ReviewWatch {
            session: 1,
            number: 2,
            watch: Watch {
                operation: CAPTURE,
                generation: 5,
                owner: 7,
                target: 8,
            },
            requester: "org.sumi.reader".into(),
            destination: "org.sumi.editor".into(),
        };
        let mut b = [0; 512];
        let n = q.encode(&mut b).unwrap();
        crate::header::set_txid(&mut b, 4).unwrap();
        assert_eq!(ReviewWatch::decode(&b[..n]), Ok(q.clone()));
        q.requester = "spoof\n".into();
        assert!(q.encode(&mut b).is_err());
        q.requester = "ok".into();
        q.watch.operation = 3;
        assert!(q.encode(&mut b).is_err());
        q.watch.operation = AUTOMATE;
        q.watch.owner = q.watch.target;
        assert!(q.encode(&mut b).is_err());
    }
}
