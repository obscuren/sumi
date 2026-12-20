//! Retained sources for a completely unreadable file extent. A plan
//! contains verified parent pointers, never cached data. A second read
//! under publication serialization must still reproduce the whole digest.
use crate::{
    BIG, BLOCK, Disk, Error, FileRange, ObjKind,
    check::checkpoint,
    data::copy_overlap,
    format::{BlockPtr, KIND_DATA},
    object::Inode,
    store::Store,
    volume::Named,
};
use alloc::{vec, vec::Vec};

pub(crate) struct Search {
    target: BlockPtr,
    file: FileRange,
    volume_id: u64,
    pub(crate) found: Option<Source>,
}

/// At most one BIG extent or 32 small extents. A candidate is local to
/// one verified file version. Never splice pieces across different cuts.
pub(crate) struct Source {
    target: BlockPtr,
    file: FileRange,
    matches: bool,
    pieces: Vec<(u64, BlockPtr)>,
}

impl Search {
    pub(crate) async fn start<D: Disk>(
        store: &mut Store<D>,
        target: BlockPtr,
        file: Option<(u64, FileRange)>,
    ) -> Result<Option<Self>, Error> {
        let Some((volume_id, file)) = file else {
            return Ok(None);
        };
        if target.kind != KIND_DATA || file.length <= file.offset {
            return Ok(None);
        }
        // A healthy twin is cheaper. Confirmation always re-reads both
        // physical copies, even if a twin has recovered in the meantime.
        checkpoint().await;
        if store.inspect_replicas(&target, None)?.bytes.is_ok() {
            return Ok(None);
        }
        Ok(Some(Self {
            target,
            file,
            volume_id,
            found: None,
        }))
    }

    pub(crate) fn begin(&self, n: &Named) -> Option<Source> {
        if self.found.is_some()
            || !matches!(n, Named::Live {id,uuid,..} if *id == self.volume_id && *uuid == self.file.volume)
        {
            return None;
        }
        Some(Source {
            target: self.target,
            file: self.file,
            matches: false,
            pieces: Vec::new(),
        })
    }

    pub(crate) async fn consider<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        src: Source,
    ) -> Result<(), Error> {
        if src.matches && !src.pieces.is_empty() && src.read(store).await?.is_some() {
            self.found = Some(src);
        }
        Ok(())
    }
}

impl Source {
    pub(crate) fn inode(&mut self, obj: u64, inode: &Inode) {
        if self.file.object.0 != obj {
            return;
        }
        let end = self
            .file
            .offset
            .saturating_add(u64::from(self.target.blocks) * BLOCK as u64);
        self.matches = inode.kind == ObjKind::File
            && self.file.owner == inode.uid
            && inode.size >= end.min(self.file.length);
    }

    pub(crate) fn extent(&mut self, obj: u64, offset: u64, ptr: BlockPtr) {
        if !self.matches || obj != self.file.object.0 {
            return;
        }
        let end = self
            .file
            .offset
            .saturating_add(u64::from(self.target.blocks) * BLOCK as u64);
        let limit = offset.saturating_add(u64::from(ptr.blocks) * BLOCK as u64);
        if offset >= end || limit <= self.file.offset {
            return;
        }
        // K1 plus the complete walk guarantee physical injectivity. Never
        // accept a snapshot, clone or older root naming the same allocation.
        if self.pieces.len() == usize::from(BIG)
            || ptr.addr == self.target.addr
            || (ptr.blocks == self.target.blocks
                && offset == self.file.offset
                && ptr.checksum != self.target.checksum)
        {
            self.matches = false;
            return;
        }
        self.pieces.push((offset, ptr));
    }

    // Only the overlapping bytes contribute to the destination. Each source
    // extent is verified as a whole; holes contribute their defined zeroes.
    pub(crate) async fn read<D: Disk>(
        &self,
        store: &mut Store<D>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut bytes = vec![0; usize::from(self.target.blocks) * BLOCK];
        let map = store.chunks();
        let dest = map
            .locate(self.target.addr, self.target.blocks)
            .map_err(|_| Error::Invalid)?;
        for &(offset, ptr) in &self.pieces {
            checkpoint().await;
            let source = store
                .chunks()
                .locate(ptr.addr, ptr.blocks)
                .map_err(|_| Error::Invalid)?;
            for a in source.into_iter().flatten() {
                if dest.into_iter().flatten().any(|b| {
                    a < b.saturating_add(u64::from(self.target.blocks))
                        && b < a.saturating_add(u64::from(ptr.blocks))
                }) {
                    return Ok(None);
                }
            }
            let copies = store.inspect_replicas(&ptr, None)?;
            if !store.is_read_only() && copies.faults.iter().any(Option::is_some) {
                // A verified alternate might itself have lost redundancy.
                store.repairs.require_rescan();
            }
            let Ok(part) = copies.bytes else {
                return Ok(None);
            };
            copy_overlap(&mut bytes, self.file.offset, offset, &part);
        }
        if *blake3::hash(&bytes).as_bytes() == self.target.checksum {
            Ok(Some(bytes))
        } else {
            Ok(None)
        }
    }
}
