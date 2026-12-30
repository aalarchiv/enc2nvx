// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which pieces of an area's outline are filled but not drawn.
//!
//! A chart engine draws the outline of an area record by record; a record marked "fill only" is
//! left out.  Edges that are no limit of the object get the mark:
//! * every class: the edges on the block border, where the area was cut;
//! * zones ([`ZONES`]): the edges along the shore line or land, the edges shared with another
//!   area of the class with the same attributes ([`ONE_ZONE`]: whatever the attributes) on the
//!   other side, and the edges along the limit of the charted data, where the source cell ends.
//!   Two areas one on top of the other have a common limit, which is drawn.  An area less than two
//!   grid steps wide, or folded onto one line there, is no neighbour.  Where the grid turned a
//!   narrow part of an area over, the direction of its ring says the wrong side: a point beside
//!   the edge has to lie inside an area of the zone on both sides.
//!
//! Any other edge of a zone is its limit and is drawn.

use std::cell::RefCell;
use std::collections::HashMap;

/// A grid point of a block.
pub(crate) type G = (u16, u16);

const ZONES: [&str; 31] = [
    "ACHARE", "ACHBRT", "ADMARE", "CBLARE", "CONZNE", "COSARE", "CTNARE", "CTSARE", "CUSZNE",
    "DMPGRD", "DWRTPT", "EXEZNE", "FAIRWY", "FRPARE", "FSHFAC", "FSHGRD", "FSHZNE", "HRBARE",
    "ICNARE", "ISTZNE", "MARCUL", "MIPARE", "OSPARE", "PIPARE", "RCTLPT", "RESARE", "SUBTLN",
    "TESARE", "TSEZNE", "TSSLPT", "TSSRON",
];
const ONE_ZONE: [&str; 2] = ["ADMARE", "CBLARE"];
/// Attribute of the coverage area the converter makes itself: no limit of source data.
pub(crate) const EXTENT: &str = "__extent";

pub(crate) fn is_zone(cls: &str) -> bool {
    ZONES.contains(&cls)
}

pub(crate) fn is_one_zone(cls: &str) -> bool {
    ONE_ZONE.contains(&cls)
}

pub(crate) fn is_shore_line(cls: &str) -> bool {
    matches!(cls, "COALNE" | "SLCONS")
}

/// A north-south (`axis` 0) or east-west (1) edge at the coordinate `at`.
struct Axial {
    axis: u8,
    at: u16,
    lo: u16,
    hi: u16,
}

fn axial(p: G, q: G) -> Option<Axial> {
    let (axis, at, a, b) = if p.0 == q.0 {
        (0, p.0, p.1, q.1)
    } else if p.1 == q.1 {
        (1, p.1, p.0, q.0)
    } else {
        return None;
    };
    Some(Axial {
        axis,
        at,
        lo: a.min(b),
        hi: a.max(b),
    })
}

/// Whether the area with the outlines `rings` lies to the left of ring `k`: the direction of the
/// ring, turned round when it is a hole (an odd number of the other rings holds a point beside
/// its longest edge off the block border).  An edge alone does not tell: a cut ring may run along
/// the border to and fro.
fn inside_left(rings: &[Vec<G>], k: usize, last: u16) -> bool {
    let int = |p: G| (p.0 as i64, p.1 as i64);
    let mut area = 0;
    let mut best = (0, None);
    for w in rings[k].windows(2) {
        let (p, q) = (int(w[0]), int(w[1]));
        area += p.0 * q.1 - q.0 * p.1;
        let d = (q.0 - p.0).pow(2) + (q.1 - p.1).pow(2);
        if d > best.0 && !axial(w[0], w[1]).is_some_and(|a| a.at == 0 || a.at == last) {
            best = (d, Some((w[0], w[1])));
        }
    }
    let mut left = area > 0;
    let Some((a, b)) = best.1 else { return left };
    let f = |p: G| (p.0 as f64, p.1 as f64);
    let ((ax, ay), (bx, by)) = (f(a), f(b));
    let size = (best.0 as f64).sqrt() * if left { 64.0 } else { -64.0 };
    let x = (ax + bx) / 2.0 - (by - ay) / size;
    let y = (ay + by) / 2.0 + (bx - ax) / size;
    let others = rings.iter().enumerate().filter(|(i, _)| *i != k);
    if odd(others.map(|(_, r)| r), x, y) {
        left = !left;
    }
    left
}

/// Whether the point lies inside the outlines: an odd number of edges to the right of it.
fn odd<'a>(rings: impl Iterator<Item = &'a Vec<G>>, x: f64, y: f64) -> bool {
    let f = |p: G| (p.0 as f64, p.1 as f64);
    let mut odd = false;
    for w in rings.flat_map(|r| r.windows(2)) {
        let ((px, py), (qx, qy)) = (f(w[0]), f(w[1]));
        if (py > y) != (qy > y) && x < px + (qx - px) * (y - py) / (qy - py) {
            odd = !odd;
        }
    }
    odd
}

/// Whether a ring is less than two grid steps wide on the average.
fn sliver(g: &[G]) -> bool {
    let (mut area, mut len) = (0i64, 0i64);
    for w in g.windows(2) {
        let ((px, py), (qx, qy)) = (w[0], w[1]);
        area += px as i64 * qy as i64 - qx as i64 * py as i64;
        len += px.abs_diff(qx).max(py.abs_diff(qy)) as i64;
    }
    area.abs() < 2 * len
}

/// The ring number of shore lines.
const SHORE: usize = usize::MAX;

/// Low end, high end, ring number, upwards in the ring.
type Span = (u16, u16, usize, bool);

/// Whether an edge counts: its ring number, its direction in the ring, the part in question.
type Counts<'a> = &'a dyn Fn(usize, bool, G, G) -> bool;

/// Edges of some objects.  North-south and east-west ones are compared as intervals: the
/// neighbour cell has its own vertices along the common border.
#[derive(Default)]
struct Edges {
    /// (ring number, first point before the second in the ring)
    pairs: HashMap<(G, G), Vec<(usize, bool)>>,
    lines: HashMap<(u8, u16), Vec<Span>>,
}

impl Edges {
    fn add(&mut self, g: &[G], last: u16, ring: usize) {
        for w in g.windows(2) {
            let (p, q) = (w[0], w[1]);
            match axial(p, q) {
                None => {
                    let row = self.pairs.entry((p.min(q), p.max(q))).or_default();
                    row.push((ring, p < q));
                }
                Some(a) if a.at != 0 && a.at != last => {
                    let row = self.lines.entry((a.axis, a.at)).or_default();
                    row.push((a.lo, a.hi, ring, p < q));
                }
                Some(_) => {}
            }
        }
    }

    /// Whether the edge is there and `counts`.
    fn has(&self, p: G, q: G, counts: Counts) -> bool {
        self.pairs.get(&(p.min(q), p.max(q))).is_some_and(|v| {
            v.iter()
                .any(|&(r, up)| (r == SHORE || !v.contains(&(r, !up))) && counts(r, up, p, q))
        })
    }

    /// The intervals inside the edge `a` that count.
    fn spans(&self, a: &Axial, counts: Counts, out: &mut Vec<(u16, u16)>) {
        let Some(row) = self.lines.get(&(a.axis, a.at)) else {
            return;
        };
        let at = |v: u16| if a.axis == 0 { (a.at, v) } else { (v, a.at) };
        for &(lo, hi, r, up) in row {
            let (from, to) = (lo.max(a.lo), hi.min(a.hi));
            if from < to
                && (r == SHORE || !row.contains(&(lo, hi, r, !up)))
                && counts(r, up, at(from), at(to))
            {
                out.push((from, to));
            }
        }
    }
}

/// What two areas must have in common to be one zone: layer, class byte, attributes.
pub(crate) type Key = (usize, u8, Vec<u8>);

/// A piece of a ring; `hidden` = fill only.
#[derive(Debug, PartialEq)]
pub(crate) struct Piece {
    pub points: Vec<G>,
    pub hidden: bool,
}

/// The outlines of one block.
pub(crate) struct Limits {
    last: u16,
    shore: Edges,
    zones: HashMap<Key, Edges>,
    areas: Vec<Vec<Vec<G>>>,
    /// ring number -> (area, ring of the area)
    rings: Vec<(usize, usize)>,
    left: RefCell<HashMap<usize, bool>>,
    /// the areas of a zone with their boxes (x0, y0, x1, y1)
    members: HashMap<Key, Vec<([u16; 4], usize)>>,
}

impl Limits {
    /// `last`: the last grid line of the block.
    pub fn new(last: u16) -> Limits {
        Limits {
            last,
            shore: Edges::default(),
            zones: HashMap::new(),
            areas: Vec::new(),
            rings: Vec::new(),
            left: RefCell::default(),
            members: HashMap::new(),
        }
    }

    /// A shore line, an outline of land or of the charted data.
    pub fn add_shore(&mut self, g: &[G]) {
        self.shore.add(g, self.last, SHORE);
    }

    /// An area of a zone -> the number of its first ring.
    pub fn add_zone(&mut self, key: &Key, rings: Vec<Vec<G>>) -> usize {
        let first = self.rings.len();
        let e = self.zones.entry(key.clone()).or_default();
        for (i, g) in rings.iter().enumerate() {
            if !sliver(g) {
                e.add(g, self.last, first + i);
            }
            self.rings.push((self.areas.len(), i));
        }
        let mut b = [u16::MAX, u16::MAX, 0, 0];
        for &(x, y) in rings.iter().flatten() {
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        let row = self.members.entry(key.clone()).or_default();
        row.push((b, self.areas.len()));
        self.areas.push(rings);
        first
    }

    /// Whether a point 1/64 of a grid step beside the middle of the edge lies in an area of the
    /// zone on either side.
    fn both_sides(&self, key: &Key, p: G, q: G) -> bool {
        let (p, q) = (p.min(q), p.max(q));
        let f = |p: G| (p.0 as f64, p.1 as f64);
        let ((ax, ay), (bx, by)) = (f(p), f(q));
        let size = ((bx - ax) * (bx - ax) + (by - ay) * (by - ay)).sqrt() * 64.0;
        let (x, y) = ((ax + bx) / 2.0, (ay + by) / 2.0);
        let (dx, dy) = ((by - ay) / size, (bx - ax) / size);
        let near: Vec<usize> = self.members.get(key).map_or(Vec::new(), |m| {
            m.iter()
                .filter(|(b, _)| {
                    let b = b.map(f64::from);
                    b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3]
                })
                .map(|m| m.1)
                .collect()
        });
        [(x - dx, y + dy), (x + dx, y - dy)]
            .iter()
            .all(|&(x, y)| near.iter().any(|&k| odd(self.areas[k].iter(), x, y)))
    }

    /// Whether the area of the ring lies to the left of it.
    fn left(&self, ring: usize) -> bool {
        if let Some(&l) = self.left.borrow().get(&ring) {
            return l;
        }
        let (area, k) = self.rings[ring];
        let l = inside_left(&self.areas[area], k, self.last);
        self.left.borrow_mut().insert(ring, l);
        l
    }

    /// The ring `g` in pieces; consecutive ones share their junction point.  `zone`: the key and
    /// the number of the ring, None for other classes.
    pub fn pieces(&self, g: &[G], zone: Option<(&Key, usize)>) -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        let mut from = g.first().copied().unwrap_or_default();
        let mut put = |q: G, hidden: bool| {
            match out.last_mut() {
                Some(l) if l.hidden == hidden => l.points.push(q),
                _ => out.push(Piece {
                    points: vec![from, q],
                    hidden,
                }),
            }
            from = q;
        };
        let same = zone.and_then(|(k, ring)| self.zones.get(k).map(|e| (e, ring)));
        for w in g.windows(2) {
            let (p, q) = (w[0], w[1]);
            let a = axial(p, q);
            if a.as_ref().is_some_and(|a| a.at == 0 || a.at == self.last) {
                put(q, true);
                continue;
            }
            let Some((edges, ring)) = same else {
                put(q, false);
                continue;
            };
            // the other ring's area lies on the other side of this edge
            let across = |r: usize, up: bool, from: G, to: G| {
                self.rings[r].0 != self.rings[ring].0
                    && (self.left(r) == up) != (self.left(ring) == (p < q))
                    && zone.is_some_and(|(key, _)| self.both_sides(key, from, to))
            };
            let Some(a) = a else {
                put(
                    q,
                    self.shore.has(p, q, &|_, _, _, _| true) || edges.has(p, q, &across),
                );
                continue;
            };
            let mut found = Vec::new();
            self.shore.spans(&a, &|_, _, _, _| true, &mut found);
            edges.spans(&a, &across, &mut found);
            for (lo, hi, hidden) in steps(found, a.lo, a.hi, q > p) {
                let v = if q > p { hi } else { lo };
                put(if a.axis == 0 { (a.at, v) } else { (v, a.at) }, hidden);
            }
        }
        out
    }
}

/// The interval lo..hi cut where the intervals `found` begin and end: (from, to, inside one).
fn steps(mut found: Vec<(u16, u16)>, lo: u16, hi: u16, up: bool) -> Vec<(u16, u16, bool)> {
    found.sort_unstable();
    let mut out = Vec::new();
    let mut at = lo;
    for (a, b) in found {
        if a > at {
            out.push((at, a, false));
            at = a;
        }
        if b > at {
            match out.last_mut() {
                Some(l) if l.2 => l.1 = b,
                _ => out.push((at, b, true)),
            }
            at = b;
        }
    }
    if at < hi {
        out.push((at, hi, false));
    }
    if !up {
        out.reverse();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(points: &[G], hidden: bool) -> Piece {
        Piece {
            points: points.to_vec(),
            hidden,
        }
    }

    #[test]
    fn shore_seam_and_border_are_not_drawn() {
        let mut l = Limits::new(100);
        let key: Key = (0, 1, vec![]);
        // the area reaches the west border, its north side is the shore, the upper half of its
        // east side touches another area of the zone
        let ring = [(0, 10), (50, 10), (50, 50), (20, 70), (0, 60), (0, 10)];
        l.add_shore(&[(20, 70), (50, 50)]);
        let one = l.add_zone(&key, vec![ring.to_vec()]);
        let east = vec![(50, 30), (90, 30), (90, 80), (50, 80), (50, 30)];
        l.add_zone(&key, vec![east.clone()]);
        assert_eq!(
            l.pieces(&ring, Some((&key, one))),
            [
                piece(&[(0, 10), (50, 10), (50, 30)], false),
                piece(&[(50, 30), (50, 50), (20, 70)], true),
                piece(&[(20, 70), (0, 60)], false),
                piece(&[(0, 60), (0, 10)], true),
            ]
        );
        // whatever the direction of the neighbour's ring; one on top of the other has no seam
        let back = |g: &[G]| g.iter().rev().copied().collect::<Vec<G>>();
        for (area, seams) in [
            (ring.to_vec(), 0),
            (back(&ring), 0),
            (back(&east), 1),
            (east.clone(), 1),
        ] {
            let mut l = Limits::new(100);
            l.add_zone(&key, vec![area]);
            let k = l.add_zone(&key, vec![ring.to_vec()]);
            let got = l.pieces(&ring, Some((&key, k)));
            // one hidden piece more than the border
            assert_eq!(got.iter().filter(|p| p.hidden).count(), 1 + seams);
        }
        // no zone: the border only
        let other = l.pieces(&ring, None);
        assert_eq!(
            other.iter().map(|p| p.hidden).collect::<Vec<_>>(),
            [false, true]
        );
    }

    #[test]
    fn a_sliver_is_no_neighbour() {
        let key: Key = (0, 1, vec![]);
        let ring = vec![(10, 10), (50, 20), (90, 40), (90, 80), (10, 80), (10, 10)];
        let mut l = Limits::new(100);
        let k = l.add_zone(&key, vec![ring.clone()]);
        l.add_zone(
            &key,
            vec![vec![(90, 40), (50, 20), (10, 10), (50, 19), (90, 40)]],
        );
        // folded onto one line where the two touch
        let fold = [(50, 20), (10, 10), (50, 20), (90, 1), (5, 1), (50, 20)];
        l.add_zone(&key, vec![fold.to_vec()]);
        assert_eq!(l.pieces(&ring, Some((&key, k))), [piece(&ring, false)]);
    }

    #[test]
    fn a_part_turned_over_is_no_neighbour() {
        // the neighbour's narrow end lies turned over on top of the area: its edge there runs as
        // if it were on the other side
        let key: Key = (0, 1, vec![]);
        let ring = vec![(10, 10), (50, 10), (50, 50), (10, 50), (10, 10)];
        let mut l = Limits::new(100);
        let k = l.add_zone(&key, vec![ring.clone()]);
        let turned = [
            (50, 20),
            (49, 20),
            (49, 30),
            (50, 30),
            (50, 40),
            (90, 60),
            (90, 5),
            (60, 5),
            (50, 30),
            (50, 20),
        ];
        l.add_zone(&key, vec![turned.to_vec()]);
        let got = l.pieces(&ring, Some((&key, k)));
        let hidden: Vec<_> = got.iter().filter(|p| p.hidden).collect();
        assert_eq!(hidden, [&piece(&[(50, 30), (50, 40)], true)]);
    }

    #[test]
    fn side_of_a_ring() {
        let outer = vec![(0, 0), (50, 0), (50, 50), (0, 50), (0, 0)];
        let hole = vec![(10, 10), (20, 12), (20, 20), (10, 20), (10, 10)];
        let back = |g: &[G]| g.iter().rev().copied().collect::<Vec<G>>();
        for (o, h) in [(false, false), (false, true), (true, false), (true, true)] {
            let a = if o { back(&outer) } else { outer.clone() };
            let b = if h { back(&hole) } else { hole.clone() };
            let rings = [a, b];
            assert_eq!(inside_left(&rings, 0, 100), !o);
            assert_eq!(inside_left(&rings, 1, 100), h);
        }
        // to and fro along the border: longer than any edge of the area itself
        let cut = vec![(0, 0), (9, 1), (9, 9), (0, 9), (0, 90), (0, 0)];
        assert!(inside_left(&[cut], 0, 100));
    }

    #[test]
    fn an_edge_is_cut_where_the_neighbours_end() {
        let f = vec![(5, 8), (0, 2), (7, 9)];
        let up = [(0, 2, true), (2, 5, false), (5, 9, true), (9, 12, false)];
        assert_eq!(steps(f.clone(), 0, 12, true), up);
        assert!(steps(f, 0, 12, false).iter().eq(up.iter().rev()));
    }
}
