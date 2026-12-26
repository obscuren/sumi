//! The nodes a walk has read, kept small for the other roots and views that reach them.
//!
//! Neighbouring roots share nearly all their nodes. Each root still visits every node it reaches:
//! its bounds, its commit, its chunk map and its references are its own. Only reading the copies
//! and their checksums is spared.

use crate::format::{BlockPtr, Node, TY_INLINE};
use crate::{BLOCK, INLINE_MAX};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// The most bytes of nodes a walk keeps, [`ENTRY`] for each node included. Past it a node that
/// is not kept is read again by every root that reaches it: slower, with the same checks.
const LIMIT: usize = 8 << 20;

/// What a kept node takes besides its bytes: the pointer, the slice and its place in the map.
const ENTRY: usize = 128;

pub(super) struct Kept {
    /// By address: the pointer, and the packed block. The pointer holds the block's checksum, so
    /// an equal pointer names equal bytes.
    nodes: BTreeMap<u64, (BlockPtr, Box<[u8]>)>,
    size: usize,
    limit: usize,
    /// A node found no room. Until some is dropped, none is packed in vain.
    full: bool,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::new(),
            size: 0,
            limit: LIMIT,
            full: false,
        }
    }
}

/// Empties the contents of small files in a node that has been checked. The walk looks only at
/// their length, and only to see that it is not above [`INLINE_MAX`].
pub(super) fn strip(node: &mut Node) {
    if let Node::Leaf { items, .. } = node {
        for (_, value) in items
            .iter_mut()
            .filter(|(k, v)| k.ty == TY_INLINE && v.len() <= INLINE_MAX)
        {
            *value = Vec::new();
        }
    }
}

/// The length of the run at the start of `bytes` that is zeros, or that is not: a single or
/// double zero does not end the second kind. At most 255, so that it fits a byte.
fn run(bytes: &[u8], zeros: bool) -> usize {
    let bytes = bytes.get(..255).unwrap_or(bytes);
    let end = if zeros {
        bytes.iter().position(|b| *b != 0)
    } else {
        bytes.windows(3).position(|w| w == [0; 3])
    };
    end.unwrap_or(bytes.len())
}

/// Pairs of runs: how many zeros, how many other bytes, then those bytes.
fn pack(mut block: &[u8], out: &mut Vec<u8>) {
    while !block.is_empty() {
        let (zeros, rest) = block.split_at(run(block, true));
        let (other, rest) = rest.split_at(run(rest, false));
        out.extend_from_slice(&[zeros.len() as u8, other.len() as u8]);
        out.extend_from_slice(other);
        block = rest;
    }
}

fn unpack(mut packed: &[u8]) -> Option<[u8; BLOCK]> {
    let mut block = [0; BLOCK];
    let mut at = 0;
    while let Some((&[zeros, other], rest)) = packed.split_first_chunk() {
        let (bytes, rest) = rest.split_at_checked(usize::from(other))?;
        at += usize::from(zeros);
        block.get_mut(at..at + bytes.len())?.copy_from_slice(bytes);
        at += bytes.len();
        packed = rest;
    }
    Some(block)
}

impl Kept {
    /// Keeps `node`, which `ptr` names, if there is room and memory for it.
    pub(super) fn put(&mut self, ptr: &BlockPtr, node: &Node) {
        if self.full || self.nodes.contains_key(&ptr.addr) {
            return;
        }
        let Ok(block) = node.encode() else { return };
        let mut packed = Vec::with_capacity(BLOCK);
        pack(&block, &mut packed);
        let cost = packed.len() + ENTRY;
        let mut bytes = Vec::new();
        self.full = self.size + cost > self.limit || bytes.try_reserve_exact(packed.len()).is_err();
        if self.full {
            return;
        }
        bytes.extend_from_slice(&packed);
        self.size += cost;
        self.nodes
            .insert(ptr.addr, (*ptr, bytes.into_boxed_slice()));
    }

    /// The block of the node `ptr` names, as [`strip`] left it.
    pub(super) fn get(&self, ptr: &BlockPtr) -> Option<[u8; BLOCK]> {
        let (_, packed) = self.nodes.get(&ptr.addr).filter(|(p, _)| p == ptr)?;
        unpack(packed)
    }

    /// Drops every node whose address `reached` refuses.
    pub(super) fn retain(&mut self, reached: impl Fn(u64) -> bool) {
        let (size, full) = (&mut self.size, &mut self.full);
        self.nodes.retain(|addr, (_, bytes)| {
            let stays = reached(*addr);
            if !stays {
                *size -= bytes.len() + ENTRY;
                *full = false;
            }
            stays
        });
    }
}

#[cfg(test)]
mod tests;
