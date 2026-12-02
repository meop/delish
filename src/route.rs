//! A routed packet on the wire: the far end's key, the sender's, the hops it has left, and a piece of the inner
//! packet with where that piece sits in it. A packet too big for a hop's datagrams goes as pieces, which any hop can
//! cut smaller again, and which only the far end puts back together.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use crate::msg::Key;

/// to, from, hops left, packet id, the piece's offset, the packet's length
pub const HEADER: usize = 32 + 32 + 1 + 4 + 2 + 2;
/// how long the far end waits for the rest of a packet's pieces
const KEEP: Duration = Duration::from_secs(2);
/// how many packets in pieces the far end holds at once
const MOST: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece<'a> {
    pub to: Key,
    pub from: Key,
    pub hops: u8,
    pub id: u32,
    pub offset: u16,
    pub total: u16,
    pub data: &'a [u8],
}

impl Piece<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(HEADER + self.data.len());
        p.extend_from_slice(&self.to);
        p.extend_from_slice(&self.from);
        p.push(self.hops);
        p.extend_from_slice(&self.id.to_le_bytes());
        p.extend_from_slice(&self.offset.to_le_bytes());
        p.extend_from_slice(&self.total.to_le_bytes());
        p.extend_from_slice(self.data);
        p
    }

    /// this piece as datagrams of at most `max` bytes: itself when it fits, else cut at offsets of its own
    pub fn cut(&self, max: usize) -> Vec<Vec<u8>> {
        let room = max.saturating_sub(HEADER).max(1);
        if self.data.len() <= room {
            return vec![self.encode()];
        }
        self.data
            .chunks(room)
            .enumerate()
            .map(|(i, chunk)| {
                Piece {
                    offset: self.offset + (i * room) as u16,
                    data: chunk,
                    ..self.clone()
                }
                .encode()
            })
            .collect()
    }
}

pub fn parse(d: &[u8]) -> Option<Piece<'_>> {
    if d.len() < HEADER {
        return None;
    }
    let u16_at = |at: usize| u16::from_le_bytes([d[at], d[at + 1]]);
    let piece = Piece {
        to: d[..32].try_into().ok()?,
        from: d[32..64].try_into().ok()?,
        hops: d[64],
        id: u32::from_le_bytes(d[65..69].try_into().ok()?),
        offset: u16_at(69),
        total: u16_at(71),
        data: &d[HEADER..],
    };
    let end = usize::from(piece.offset) + piece.data.len();
    (end <= usize::from(piece.total)).then_some(piece)
}

/// the far end's packets in pieces, put back together
#[derive(Default)]
pub struct Reassembly {
    parts: HashMap<(Key, u32), Part>,
}

struct Part {
    total: u16,
    pieces: BTreeMap<u16, Vec<u8>>,
    since: Instant,
}

impl Reassembly {
    /// the whole packet once its last piece has come, none before
    pub fn add(&mut self, p: &Piece, now: Instant) -> Option<Vec<u8>> {
        if p.offset == 0 && p.data.len() == usize::from(p.total) {
            return Some(p.data.to_vec());
        }
        self.parts
            .retain(|_, part| now.duration_since(part.since) < KEEP);
        if self.parts.len() >= MOST && !self.parts.contains_key(&(p.from, p.id)) {
            return None;
        }
        let part = self.parts.entry((p.from, p.id)).or_insert_with(|| Part {
            total: p.total,
            pieces: BTreeMap::new(),
            since: now,
        });
        if part.total != p.total {
            return None;
        }
        part.pieces.insert(p.offset, p.data.to_vec());
        let mut whole = Vec::with_capacity(usize::from(part.total));
        for (offset, data) in &part.pieces {
            if usize::from(*offset) != whole.len() {
                return None;
            }
            whole.extend_from_slice(data);
        }
        if whole.len() != usize::from(part.total) {
            return None;
        }
        self.parts.remove(&(p.from, p.id));
        Some(whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    fn whole(data: &[u8], id: u32) -> Piece<'_> {
        Piece {
            to: [1; 32],
            from: [2; 32],
            hops: 7,
            id,
            offset: 0,
            total: data.len() as u16,
            data,
        }
    }

    #[test]
    fn a_piece_round_trips() {
        let data = packet(100);
        let p = whole(&data, 9);
        assert_eq!(parse(&p.encode()), Some(p));
    }

    #[test]
    fn a_packet_that_fits_is_one_datagram_and_whole_on_arrival() {
        let data = packet(1200);
        let p = whole(&data, 1);
        let d = p.cut(1414);
        assert_eq!(d.len(), 1);
        let mut r = Reassembly::default();
        assert_eq!(r.add(&parse(&d[0]).unwrap(), Instant::now()), Some(data));
    }

    #[test]
    fn a_packet_too_big_goes_in_pieces_each_under_the_limit_and_comes_back_whole() {
        let data = packet(1452);
        let pieces = whole(&data, 3).cut(1200);
        assert_eq!(pieces.len(), 2);
        assert!(pieces.iter().all(|d| d.len() <= 1200));
        let mut r = Reassembly::default();
        let now = Instant::now();
        assert_eq!(
            r.add(&parse(&pieces[1]).unwrap(), now),
            None,
            "pieces may come in any order"
        );
        assert_eq!(r.add(&parse(&pieces[0]).unwrap(), now), Some(data));
    }

    #[test]
    fn a_hop_with_smaller_datagrams_cuts_a_piece_again_and_it_still_comes_back_whole() {
        let data = packet(1452);
        let first = whole(&data, 4).cut(1200);
        let mut again = Vec::new();
        for d in &first {
            again.extend(parse(d).unwrap().cut(500));
        }
        assert!(again.len() > 2 && again.iter().all(|d| d.len() <= 500));
        let mut r = Reassembly::default();
        let now = Instant::now();
        let mut got = None;
        for d in again.iter().rev() {
            got = r.add(&parse(d).unwrap(), now).or(got);
        }
        assert_eq!(got, Some(data));
    }

    #[test]
    fn pieces_of_two_packets_are_kept_apart_and_a_repeated_piece_changes_nothing() {
        let (a, b) = (packet(1000), vec![7u8; 1000]);
        let (pa, pb) = (whole(&a, 1).cut(600), whole(&b, 2).cut(600));
        let mut r = Reassembly::default();
        let now = Instant::now();
        assert_eq!(r.add(&parse(&pa[0]).unwrap(), now), None);
        assert_eq!(r.add(&parse(&pb[0]).unwrap(), now), None);
        assert_eq!(r.add(&parse(&pa[0]).unwrap(), now), None);
        assert_eq!(r.add(&parse(&pb[1]).unwrap(), now), Some(b));
        assert_eq!(r.add(&parse(&pa[1]).unwrap(), now), Some(a));
    }

    #[test]
    fn a_packet_whose_pieces_do_not_all_come_in_time_is_dropped() {
        let data = packet(1000);
        let p = whole(&data, 5).cut(600);
        let mut r = Reassembly::default();
        let now = Instant::now();
        assert_eq!(r.add(&parse(&p[0]).unwrap(), now), None);
        assert_eq!(
            r.add(&parse(&p[1]).unwrap(), now + Duration::from_secs(3)),
            None
        );
    }

    #[test]
    fn a_piece_that_runs_past_its_packet_is_refused() {
        let data = packet(10);
        let mut bad = whole(&data, 6).encode();
        bad[71..73].copy_from_slice(&5u16.to_le_bytes());
        assert_eq!(parse(&bad), None);
    }
}
