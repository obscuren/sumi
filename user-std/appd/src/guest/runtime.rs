//! A marked musl process consults only this per-job system view. It owns
//! no namespace connection, so there is no lookup fallback after review.
use super::*;
use std::collections::BTreeMap;
use sumi_abi::VMO_FROZEN_RIGHTS;
use sumi_proto::{
    NOT_FOUND, Status, UNSUPPORTED, file,
    header::{HEADER_LEN, Header, set_txid},
    kind,
};
use sumi_rt::{
    WAIT_FOREVER, port_create, port_wait,
    serve::{Handler, OpenRequest, Reply, Server},
    vmo_read,
};

const ACCESS_DENIED: Status = sumi_proto::from_error(Error::AccessDenied);
pub struct View {
    stop: Option<OwnedHandle>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Drop for View {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn bind(cmd: &mut Command, program: Bound<Program>) -> Result<Option<View>, Error> {
    let (main, runtime) = match program {
        Bound::Static(main) => (main, None),
        Bound::Dynamic {
            main,
            interpreter,
            libraries,
        } => (main, Some((interpreter, libraries))),
    };
    let (image, len) = main.into_parts();
    cmd.frozen_program(image, len);
    let Some((interpreter, libraries)) = runtime else {
        return Ok(None);
    };
    let (image, len) = interpreter.into_parts();
    let (server, client) = channel_create()?;
    let (server, client) = (own(server), own(client));
    let (stop, watch) = channel_create()?;
    let (stop, watch) = (own(stop), own(watch));
    let port = own(port_create()?);
    wait_async(raw(&watch), SIG_PEER_CLOSED, raw(&port), 1)?;
    let mut service = Server::with_allowance(raw(&port), raw(&server), 16)?;
    let mut random = [0; 8];
    sumi_rt::random_get(&mut random)?;
    let mut files = Files::new(libraries, u64::from_le_bytes(random).max(1));
    let worker = std::thread::Builder::new()
        .stack_size(128 << 10)
        .spawn(move || {
            // Transfer ownership only after thread creation succeeds.
            let _ = server.into_raw_handle();
            let _watch = watch;
            while let Ok(packet) = port_wait(raw(&port), WAIT_FOREVER) {
                if packet.key == 1 {
                    break;
                }
                service.dispatch(&packet, &mut files);
            }
            service.shutdown(&mut files);
        })
        .map_err(|_| Error::NoMemory)?;
    cmd.frozen_interpreter(image, len).handle("sys", client);
    Ok(Some(View {
        stop: Some(stop),
        worker: Some(worker),
    }))
}

const SEARCH: &[u8] = b"/sys/lib\n";
struct Files {
    names: BTreeMap<String, usize>,
    objects: Vec<(OwnedHandle, u64)>,
    connections: BTreeMap<u64, usize>,
    service_id: u64,
}
impl Files {
    fn new(libs: BTreeMap<String, Program>, service_id: u64) -> Self {
        let mut names = BTreeMap::new();
        let mut objects = Vec::new();
        names.insert(format!("etc/ld-musl-{}.path", std::env::consts::ARCH), 0);
        for (name, file) in libs {
            objects.push(file.into_parts());
            names.insert(format!("lib/{name}"), objects.len());
        }
        Self {
            names,
            objects,
            connections: BTreeMap::new(),
            service_id,
        }
    }
    fn reply(&self, index: usize, h: &Header, msg: &[u8]) -> Result<Reply, Status> {
        let object = index.checked_sub(1).map(|i| &self.objects[i]);
        let size = object.map_or(SEARCH.len() as u64, |x| x.1);
        let mut handles = vec![];
        let mut bytes = vec![0; file::StatReply::LEN];
        let n = match h.ordinal {
            file::STAT => {
                file::Stat::decode(msg)?;
                file::StatReply {
                    size,
                    kind: kind::FILE,
                    uid: 0,
                    gid: 0,
                    mode: if index == 0 { 0o444 } else { 0o555 },
                    mtime_ns: 0,
                    file_id: index as u64 + 1,
                    service_id: self.service_id,
                }
                .encode(&mut bytes)?
            }
            file::READ => {
                let r = file::Read::decode(msg)?;
                let start = r.offset.min(size);
                let len = (size - start).min(r.len as u64).min(file::READ_MAX as u64) as usize;
                let mut data = vec![0; len];
                if let Some((vmo, _)) = object {
                    if len > 0 {
                        vmo_read(raw(vmo), start, &mut data).map_err(|_| ACCESS_DENIED)?;
                    }
                } else {
                    data.copy_from_slice(&SEARCH[start as usize..start as usize + len]);
                }
                bytes.resize(HEADER_LEN + 4 + len, 0);
                file::ReadReply { bytes: &data }.encode(&mut bytes)?
            }
            file::GET_SLICE => {
                file::GetSlice::decode(msg)?;
                let (vmo, _) = object.ok_or(UNSUPPORTED)?;
                let n = file::GetSliceReply { size }.encode(&mut bytes)?;
                handles.push(
                    handle_duplicate(raw(vmo), VMO_FROZEN_RIGHTS).map_err(|_| ACCESS_DENIED)?,
                );
                n
            }
            _ => return Err(UNSUPPORTED),
        };
        bytes.truncate(n);
        let _ = set_txid(&mut bytes, h.txid);
        Ok(Reply { bytes, handles })
    }
}
impl Handler for Files {
    fn open(&mut self, q: &OpenRequest<'_>) -> Result<u32, Status> {
        if q.from.is_some()
            || q.on_behalf_of.is_some()
            || q.flags != 0
            || self.connections.len() >= 16
        {
            return Err(ACCESS_DENIED);
        }
        let index = *self.names.get(q.path).ok_or(NOT_FOUND)?;
        self.connections.insert(q.conn, index);
        Ok(kind::FILE)
    }
    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for h in handles {
            drop(own(*h));
        }
        let h = Header::decode(msg).ok()?;
        if !handles.is_empty() {
            return Some(Reply::status(&h, ACCESS_DENIED));
        }
        Some(
            self.reply(*self.connections.get(&conn)?, &h, msg)
                .unwrap_or_else(|s| Reply::status(&h, s)),
        )
    }
    fn closed(&mut self, conn: u64) {
        self.connections.remove(&conn);
    }
}
