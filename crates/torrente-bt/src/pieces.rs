//! Bitfields and the piece manager: rarest-first/sequential selection, block tracking,
//! endgame and the in-memory write cache for pieces being assembled.

use std::collections::{BTreeMap, HashSet};

use rand::Rng;

use crate::wire::BLOCK_SIZE;

/// A compact set of piece indices.
#[derive(Clone, PartialEq, Eq)]
pub struct Bitfield {
    bits: Vec<u8>,
    len: u32,
    count: u32,
}

impl std::fmt::Debug for Bitfield {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bitfield({}/{})", self.count, self.len)
    }
}

impl Bitfield {
    pub fn new(len: u32) -> Self {
        Bitfield {
            bits: vec![0; len.div_ceil(8) as usize],
            len,
            count: 0,
        }
    }

    pub fn full(len: u32) -> Self {
        let mut b = Self::new(len);
        for i in 0..len {
            b.set(i);
        }
        b
    }

    /// Parses a peer's bitfield. Returns `None` if the length is wrong; spare bits are
    /// cleared.
    pub fn from_bytes(bytes: &[u8], len: u32) -> Option<Self> {
        if bytes.len() != len.div_ceil(8) as usize {
            return None;
        }
        let mut b = Bitfield {
            bits: bytes.to_vec(),
            len,
            count: 0,
        };
        let spare = (8 - len % 8) % 8;
        if spare > 0 {
            if let Some(last) = b.bits.last_mut() {
                *last &= 0xffu8 << spare;
            }
        }
        b.count = b.bits.iter().map(|x| x.count_ones()).sum();
        Some(b)
    }

    pub fn len(&self) -> u32 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn count(&self) -> u32 {
        self.count
    }
    pub fn is_full(&self) -> bool {
        self.count == self.len
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bits
    }

    pub fn get(&self, i: u32) -> bool {
        i < self.len && self.bits[(i / 8) as usize] & (0x80 >> (i % 8)) != 0
    }

    /// Sets bit `i`; returns true if it was not set before.
    pub fn set(&mut self, i: u32) -> bool {
        if i >= self.len || self.get(i) {
            return false;
        }
        self.bits[(i / 8) as usize] |= 0x80 >> (i % 8);
        self.count += 1;
        true
    }

    pub fn clear(&mut self, i: u32) -> bool {
        if !self.get(i) {
            return false;
        }
        self.bits[(i / 8) as usize] &= !(0x80 >> (i % 8));
        self.count -= 1;
        true
    }

    pub fn iter_set(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.len).filter(move |&i| self.get(i))
    }
}

/// Download priority of a piece (derived from file priorities).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Skip = 0,
    Normal = 1,
    High = 2,
}

/// A block request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockReq {
    pub piece: u32,
    pub offset: u32,
    pub len: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockState {
    Free,
    /// Requested from `n` peers (more than one only in endgame).
    Requested(u8),
    Received,
}

struct Partial {
    blocks: Vec<BlockState>,
    received: u32,
    data: Vec<u8>,
}

/// Result of storing a block.
#[derive(Debug, PartialEq, Eq)]
pub enum BlockResult {
    /// Not requested / already have it: ignore (counts as wasted bytes).
    Unexpected,
    Stored,
    /// All blocks received: verify and write this piece.
    Complete(Vec<u8>),
}

pub struct PieceManager {
    num_pieces: u32,
    piece_len: u64,
    total_len: u64,
    have: Bitfield,
    /// Pieces being verified/written (not yet in `have`, not to be requested).
    verifying: HashSet<u32>,
    priority: Vec<Priority>,
    availability: Vec<u16>,
    partial: BTreeMap<u32, Partial>,
    /// Soft cap on simultaneously assembled pieces (write cache budget).
    max_partials: usize,
    /// Piece buffers given back after verification/writing, reused for new pieces so a
    /// download does not allocate (and page-fault) a fresh piece-sized buffer each time.
    pool: Vec<Vec<u8>>,
}

impl PieceManager {
    pub fn new(num_pieces: u32, piece_len: u64, total_len: u64, cache_bytes: usize) -> Self {
        // Byte budget for pieces being assembled; at least two pieces so a download can
        // always progress, even when one piece is larger than the budget.
        let max_partials = (cache_bytes as u64 / piece_len.max(1)).clamp(2, 512) as usize;
        PieceManager {
            num_pieces,
            piece_len,
            total_len,
            have: Bitfield::new(num_pieces),
            verifying: HashSet::new(),
            priority: vec![Priority::Normal; num_pieces as usize],
            availability: vec![0; num_pieces as usize],
            partial: BTreeMap::new(),
            max_partials,
            pool: Vec::new(),
        }
    }

    pub fn num_pieces(&self) -> u32 {
        self.num_pieces
    }

    pub fn piece_size(&self, i: u32) -> u32 {
        let start = i as u64 * self.piece_len;
        (self.total_len - start).min(self.piece_len) as u32
    }

    fn block_count(&self, i: u32) -> u32 {
        self.piece_size(i).div_ceil(BLOCK_SIZE)
    }

    fn block_len(&self, piece: u32, block: u32) -> u32 {
        let size = self.piece_size(piece);
        (size - block * BLOCK_SIZE).min(BLOCK_SIZE)
    }

    pub fn have(&self) -> &Bitfield {
        &self.have
    }

    pub fn set_have(&mut self, have: Bitfield) {
        for i in have.iter_set() {
            self.partial.remove(&i);
        }
        self.have = have;
    }

    pub fn set_priorities(&mut self, p: Vec<Priority>) {
        if p.len() == self.num_pieces as usize {
            self.priority = p;
        }
    }

    pub fn priority(&self, i: u32) -> Priority {
        self.priority[i as usize]
    }

    pub fn availability(&self, i: u32) -> u16 {
        self.availability[i as usize]
    }

    /// True if piece `i` still has to be downloaded.
    pub fn wanted(&self, i: u32) -> bool {
        !self.have.get(i) && self.priority[i as usize] != Priority::Skip
    }

    /// Everything wanted has been downloaded (and verified).
    pub fn is_complete(&self) -> bool {
        (0..self.num_pieces).all(|i| !self.wanted(i))
    }

    pub fn is_seed(&self) -> bool {
        self.have.is_full()
    }

    /// Bytes still needed among wanted pieces.
    pub fn bytes_left(&self) -> u64 {
        (0..self.num_pieces)
            .filter(|&i| self.wanted(i))
            .map(|i| self.piece_size(i) as u64)
            .sum()
    }

    /// Bytes verified on disk.
    pub fn bytes_have(&self) -> u64 {
        self.have
            .iter_set()
            .map(|i| self.piece_size(i) as u64)
            .sum()
    }

    pub fn peer_bitfield(&mut self, bf: &Bitfield) {
        for i in bf.iter_set() {
            let a = &mut self.availability[i as usize];
            *a = a.saturating_add(1);
        }
    }

    pub fn peer_have(&mut self, i: u32) {
        if let Some(a) = self.availability.get_mut(i as usize) {
            *a = a.saturating_add(1);
        }
    }

    pub fn peer_gone(&mut self, bf: &Bitfield) {
        for i in bf.iter_set() {
            let a = &mut self.availability[i as usize];
            *a = a.saturating_sub(1);
        }
    }

    /// Endgame: every missing wanted block is already requested from someone.
    pub fn in_endgame(&self) -> bool {
        let any_free_partial = self
            .partial
            .values()
            .any(|p| p.blocks.contains(&BlockState::Free));
        if any_free_partial {
            return false;
        }
        !(0..self.num_pieces).any(|i| {
            self.wanted(i) && !self.partial.contains_key(&i) && !self.verifying.contains(&i)
        })
    }

    /// Picks up to `max` blocks to request from a peer that has `peer` pieces.
    /// `own` are blocks already outstanding to this peer (never duplicated).
    pub fn pick(
        &mut self,
        peer: &Bitfield,
        max: usize,
        sequential: bool,
        own: &HashSet<BlockReq>,
    ) -> Vec<BlockReq> {
        let mut out = Vec::new();
        if max == 0 {
            return out;
        }
        // 1. Continue pieces in progress (finishing pieces frees memory and lets us share).
        let mut partial_order: Vec<u32> = self
            .partial
            .keys()
            .copied()
            .filter(|&i| peer.get(i) && self.priority[i as usize] != Priority::Skip)
            .collect();
        if !sequential {
            partial_order.sort_by_key(|i| {
                let p = &self.partial[i];
                (
                    std::cmp::Reverse(self.priority[*i as usize]),
                    std::cmp::Reverse(p.received),
                )
            });
        } else {
            partial_order.sort_by_key(|i| (std::cmp::Reverse(self.priority[*i as usize]), *i));
        }
        for i in partial_order {
            self.take_free(i, max, &mut out);
            if out.len() >= max {
                return out;
            }
        }
        // 2. Start new pieces.
        while out.len() < max && self.partial.len() + self.verifying.len() < self.max_partials {
            let Some(i) = self.choose_new(peer, sequential) else {
                break;
            };
            let blocks = self.block_count(i) as usize;
            let size = self.piece_size(i) as usize;
            let data = self.buffer(size);
            self.partial.insert(
                i,
                Partial {
                    blocks: vec![BlockState::Free; blocks],
                    received: 0,
                    data,
                },
            );
            self.take_free(i, max, &mut out);
        }
        // 3. Endgame: duplicate outstanding requests (max 2 peers per block).
        if out.is_empty() && self.in_endgame() {
            let ids: Vec<u32> = self
                .partial
                .keys()
                .copied()
                .filter(|&i| peer.get(i))
                .collect();
            for i in ids {
                let n = self.block_count(i);
                for b in 0..n {
                    if out.len() >= max {
                        return out;
                    }
                    let len = self.block_len(i, b);
                    let req = BlockReq {
                        piece: i,
                        offset: b * BLOCK_SIZE,
                        len,
                    };
                    let p = self.partial.get_mut(&i).expect("partial");
                    if let BlockState::Requested(c) = p.blocks[b as usize] {
                        if c < 2 && !own.contains(&req) {
                            p.blocks[b as usize] = BlockState::Requested(c + 1);
                            out.push(req);
                        }
                    }
                }
            }
        }
        out
    }

    fn take_free(&mut self, i: u32, max: usize, out: &mut Vec<BlockReq>) {
        let n = self.block_count(i);
        let lens: Vec<u32> = (0..n).map(|b| self.block_len(i, b)).collect();
        let p = self.partial.get_mut(&i).expect("partial exists");
        for b in 0..n {
            if out.len() >= max {
                return;
            }
            if p.blocks[b as usize] == BlockState::Free {
                p.blocks[b as usize] = BlockState::Requested(1);
                out.push(BlockReq {
                    piece: i,
                    offset: b * BLOCK_SIZE,
                    len: lens[b as usize],
                });
            }
        }
    }

    fn choose_new(&self, peer: &Bitfield, sequential: bool) -> Option<u32> {
        // One pass: best priority first, then (rarest first) the lowest availability, or
        // (sequential) the lowest index. Ties between equally rare pieces are broken at
        // random with reservoir sampling, so peers do not all start the same piece.
        let mut rng = rand::rng();
        let mut best: Option<(Priority, u16, u32)> = None;
        let mut ties = 0u32;
        for i in 0..self.num_pieces {
            if !peer.get(i)
                || !self.wanted(i)
                || self.partial.contains_key(&i)
                || self.verifying.contains(&i)
            {
                continue;
            }
            let prio = self.priority[i as usize];
            let av = if sequential {
                0
            } else {
                self.availability[i as usize]
            };
            match best {
                None => {
                    best = Some((prio, av, i));
                    ties = 1;
                }
                Some((bp, ba, _)) => {
                    if prio > bp || (prio == bp && av < ba) {
                        best = Some((prio, av, i));
                        ties = 1;
                    } else if prio == bp && av == ba && !sequential {
                        ties += 1;
                        if rng.random_range(0..ties) == 0 {
                            best = Some((prio, av, i));
                        }
                    }
                }
            }
        }
        best.map(|(_, _, i)| i)
    }

    /// A zeroed buffer of `size` bytes, from the pool when possible.
    fn buffer(&mut self, size: usize) -> Vec<u8> {
        match self.pool.pop() {
            Some(mut b) => {
                b.clear();
                b.resize(size, 0);
                b
            }
            None => vec![0; size],
        }
    }

    /// Gives a piece buffer back for reuse (kept only up to the write-cache budget).
    pub fn recycle(&mut self, buf: Vec<u8>) {
        if self.pool.len() < self.max_partials.min(16)
            && buf.capacity() as u64 >= self.piece_len.min(u32::MAX as u64)
        {
            self.pool.push(buf);
        }
    }

    pub fn pooled(&self) -> usize {
        self.pool.len()
    }

    /// Releases a request that will not be answered (choke, timeout, disconnect).
    pub fn cancel(&mut self, req: &BlockReq) {
        let b = (req.offset / BLOCK_SIZE) as usize;
        if let Some(p) = self.partial.get_mut(&req.piece) {
            if let Some(s) = p.blocks.get_mut(b) {
                *s = match *s {
                    BlockState::Requested(n) if n > 1 => BlockState::Requested(n - 1),
                    BlockState::Requested(_) => BlockState::Free,
                    other => other,
                };
            }
        }
    }

    /// Stores a received block.
    pub fn on_block(&mut self, piece: u32, offset: u32, data: &[u8]) -> BlockResult {
        if piece >= self.num_pieces || !offset.is_multiple_of(BLOCK_SIZE) {
            return BlockResult::Unexpected;
        }
        let b = offset / BLOCK_SIZE;
        if b >= self.block_count(piece) || data.len() as u32 != self.block_len(piece, b) {
            return BlockResult::Unexpected;
        }
        let Some(p) = self.partial.get_mut(&piece) else {
            return BlockResult::Unexpected;
        };
        match p.blocks[b as usize] {
            BlockState::Received => return BlockResult::Unexpected,
            // Accept unrequested-but-valid blocks only if they were requested at some
            // point (Free after a timeout still means the data is useful).
            BlockState::Free | BlockState::Requested(_) => {}
        }
        let start = offset as usize;
        p.data[start..start + data.len()].copy_from_slice(data);
        p.blocks[b as usize] = BlockState::Received;
        p.received += 1;
        if p.received == p.blocks.len() as u32 {
            let p = self.partial.remove(&piece).expect("partial");
            self.verifying.insert(piece);
            BlockResult::Complete(p.data)
        } else {
            BlockResult::Stored
        }
    }

    /// Records the hash check result for a completed piece.
    pub fn piece_verified(&mut self, piece: u32, ok: bool) {
        self.verifying.remove(&piece);
        if ok {
            self.have.set(piece);
        }
    }

    /// Pieces currently being assembled, with blocks received/total (for the UI).
    pub fn partial_progress(&self) -> Vec<(u32, u32, u32)> {
        self.partial
            .iter()
            .map(|(i, p)| (*i, p.received, p.blocks.len() as u32))
            .collect()
    }

    /// Drops in-progress pieces (pause / kill switch): their requests are void.
    pub fn reset_requests(&mut self) {
        for p in self.partial.values_mut() {
            for s in &mut p.blocks {
                if matches!(s, BlockState::Requested(_)) {
                    *s = BlockState::Free;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitfield_basics() {
        let mut b = Bitfield::new(10);
        assert!(b.set(0));
        assert!(!b.set(0));
        assert!(b.set(9));
        assert!(!b.set(10));
        assert_eq!(b.count(), 2);
        assert_eq!(b.as_bytes(), &[0x80, 0x40]);
        let c = Bitfield::from_bytes(&[0x80, 0x7f], 10).unwrap();
        assert_eq!(c.count(), 2, "spare bits are cleared");
        assert!(Bitfield::from_bytes(&[0], 10).is_none());
        assert!(Bitfield::full(10).is_full());
    }

    fn pm(pieces: u32, piece_len: u64) -> PieceManager {
        PieceManager::new(pieces, piece_len, pieces as u64 * piece_len, 1 << 30)
    }

    #[test]
    fn piece_buffers_are_reused() {
        let mut m = pm(8, 32 * 1024);
        let all = Bitfield::full(8);
        let reqs = m.pick(&all, 2, true, &HashSet::new());
        let block = vec![3u8; BLOCK_SIZE as usize];
        let mut done = None;
        for r in reqs {
            if let BlockResult::Complete(buf) = m.on_block(r.piece, r.offset, &block) {
                done = Some(buf);
            }
        }
        let buf = done.expect("piece 0 complete");
        let ptr = buf.as_ptr();
        m.recycle(buf);
        assert_eq!(m.pooled(), 1);
        // The next piece is assembled in the same allocation, zeroed.
        m.pick(&all, 1, true, &HashSet::new());
        assert_eq!(m.pooled(), 0);
        let p = m.partial.values().next().unwrap();
        assert_eq!(p.data.as_ptr(), ptr);
        assert!(p.data.iter().all(|&b| b == 0));
        // Undersized buffers are not kept.
        m.recycle(vec![0; 10]);
        assert_eq!(m.pooled(), 0);
    }

    #[test]
    fn picks_rarest_first() {
        let mut m = pm(4, 32 * 1024);
        let mut common = Bitfield::full(4);
        common.clear(2);
        m.peer_bitfield(&common);
        m.peer_bitfield(&common);
        m.peer_bitfield(&Bitfield::full(4));
        // piece 2 is the rarest (availability 1)
        let reqs = m.pick(&Bitfield::full(4), 2, false, &HashSet::new());
        assert_eq!(reqs.len(), 2);
        assert!(reqs.iter().all(|r| r.piece == 2));
    }

    #[test]
    fn sequential_and_priorities() {
        let mut m = pm(4, 16 * 1024);
        m.set_priorities(vec![
            Priority::Normal,
            Priority::Skip,
            Priority::High,
            Priority::Normal,
        ]);
        let peer = Bitfield::full(4);
        let r = m.pick(&peer, 1, true, &HashSet::new());
        assert_eq!(r[0].piece, 2, "high priority first");
        let r = m.pick(&peer, 1, true, &HashSet::new());
        assert_eq!(r[0].piece, 0, "then in order");
        let r = m.pick(&peer, 1, true, &HashSet::new());
        assert_eq!(r[0].piece, 3, "skipped pieces are never requested");
        // Everything wanted is requested: endgame duplicates, but never the skipped piece.
        let dup = m.pick(&peer, 10, true, &HashSet::new());
        assert!(!dup.is_empty() && dup.iter().all(|r| r.piece != 1));
    }

    #[test]
    fn assembles_and_verifies() {
        let mut m = PieceManager::new(2, 20_000, 30_000, 1 << 20);
        let peer = Bitfield::full(2);
        let reqs = m.pick(&peer, 10, true, &HashSet::new());
        assert_eq!(
            reqs.iter()
                .map(|r| (r.piece, r.offset, r.len))
                .collect::<Vec<_>>(),
            [(0, 0, 16384), (0, 16384, 3616), (1, 0, 10000)]
        );
        assert_eq!(m.on_block(0, 0, &[1; 16384]), BlockResult::Stored);
        assert_eq!(m.on_block(0, 0, &[1; 16384]), BlockResult::Unexpected);
        assert_eq!(
            m.on_block(0, 16384, &[1; 5]),
            BlockResult::Unexpected,
            "wrong length"
        );
        match m.on_block(0, 16384, &[2; 3616]) {
            BlockResult::Complete(d) => assert_eq!(d.len(), 20_000),
            other => panic!("{other:?}"),
        }
        m.piece_verified(0, true);
        assert!(m.have().get(0));
        assert_eq!(m.bytes_left(), 10_000);
        match m.on_block(1, 0, &[3; 10000]) {
            BlockResult::Complete(_) => m.piece_verified(1, false),
            other => panic!("{other:?}"),
        }
        assert!(!m.have().get(1), "failed hash is re-downloaded");
        assert_eq!(m.pick(&peer, 10, true, &HashSet::new()).len(), 1);
    }

    #[test]
    fn cancel_and_endgame() {
        let mut m = pm(1, 32 * 1024);
        let peer = Bitfield::full(1);
        let a = m.pick(&peer, 10, false, &HashSet::new());
        assert_eq!(a.len(), 2);
        assert!(m.in_endgame());
        // Another peer gets duplicates in endgame.
        let b = m.pick(&peer, 10, false, &HashSet::new());
        assert_eq!(b.len(), 2);
        // The same peer never gets its own outstanding blocks again.
        let own: HashSet<BlockReq> = a.iter().copied().collect();
        assert!(m.pick(&peer, 10, false, &own).is_empty());
        for r in a.iter().chain(b.iter()) {
            m.cancel(r);
        }
        assert!(!m.in_endgame());
        assert_eq!(m.pick(&peer, 10, false, &HashSet::new()).len(), 2);
    }
}
