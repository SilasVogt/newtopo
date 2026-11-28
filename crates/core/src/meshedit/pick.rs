//! Selection helpers for mesh mode (SPEC §9.5.9): edge loops and shortest
//! paths on an [`EditMesh`]. Own design.
//!
//! - **Edge loop**: from an edge, walk straight on through every vertex with
//!   exactly four edges that is inside the surface (the next edge is the
//!   one that shares no polygon with the edge it came from); a boundary
//!   edge follows the open boundary instead, and a line from inside the
//!   surface stops at an open boundary. At any other vertex the walk
//!   takes the edge that runs straight on (within 30°), and where it ends
//!   at an n-gon it crosses to the vertex straight across (within 20°) and
//!   carries on along the edge that leaves the n-gon there (both only if
//!   the walk back takes the same way). It stops when
//!   there is no such way on, or when it comes back to the start.
//! - **Edge ring**: from an edge, cross each quad to its opposite edge.
//! - **Shortest path**: Dijkstra over edge lengths, ties broken by the
//!   lower vertex index, so the same input always gives the same path.

use super::check_input;
use super::mesh::{EditMesh, ekey};
use crate::ops::Refusal;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

/// Undirected adjacency of a mesh: polygons per edge, neighbours per vertex.
struct Adj {
    edge_polys: BTreeMap<(u32, u32), Vec<u32>>,
    nbrs: Vec<BTreeSet<u32>>,
}

impl Adj {
    fn new(m: &EditMesh) -> Adj {
        let mut edge_polys: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
        let mut nbrs = vec![BTreeSet::new(); m.positions.len()];
        for (pi, p) in m.polygons.iter().enumerate() {
            let n = p.verts.len();
            for i in 0..n {
                let (a, b) = (p.verts[i], p.verts[(i + 1) % n]);
                edge_polys.entry(ekey(a, b)).or_default().push(pi as u32);
                nbrs[a as usize].insert(b);
                nbrs[b as usize].insert(a);
            }
        }
        Adj { edge_polys, nbrs }
    }

    fn polys(&self, a: u32, b: u32) -> &[u32] {
        self.edge_polys
            .get(&ekey(a, b))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    fn is_boundary(&self, a: u32, b: u32) -> bool {
        self.polys(a, b).len() == 1
    }

    /// The edge after `prev`→`v` on a loop, as `(from, to)`, if the loop
    /// continues. `from` is `v` except after a jump across an n-gon.
    ///
    /// A loop is the same whichever of its edges it is started from: a way
    /// on that is judged by angles counts only if the walk back from it
    /// takes the same way.
    fn next(&self, m: &EditMesh, prev: u32, v: u32) -> Option<(u32, u32)> {
        let (from, to, by_angle) = self.next_one_way(m, prev, v)?;
        if by_angle && self.next_one_way(m, to, from).map(|(a, b, _)| (a, b)) != Some((v, prev)) {
            return None;
        }
        Some((from, to))
    }

    /// [`Adj::next`] seen from one side only; the flag says that the way on
    /// was chosen by angles (not by the mesh's connectivity).
    fn next_one_way(&self, m: &EditMesh, prev: u32, v: u32) -> Option<(u32, u32, bool)> {
        let nb = &self.nbrs[v as usize];
        if self.is_boundary(prev, v) {
            // Follow the open boundary.
            let others: Vec<u32> = nb
                .iter()
                .copied()
                .filter(|&x| x != prev && self.is_boundary(v, x))
                .collect();
            return (others.len() == 1).then(|| (v, others[0], false));
        }
        if nb.len() == 4 && !nb.iter().any(|&x| self.is_boundary(v, x)) {
            let beside: BTreeSet<u32> = self
                .polys(prev, v)
                .iter()
                .flat_map(|&p| m.polygons[p as usize].verts.iter().copied())
                .collect();
            let straight: Vec<u32> = nb.iter().copied().filter(|x| !beside.contains(x)).collect();
            if straight.len() == 1 {
                return Some((v, straight[0], false));
            }
        }
        // A line that comes from inside the surface stops at an open
        // boundary: it never turns onto the boundary.
        if nb.iter().any(|&x| self.is_boundary(v, x)) {
            return None;
        }
        // Any other vertex (three edges where a line meets the side of an
        // n-gon, a pole): the edge that runs straight on, if there is one.
        let pos = |x: u32| m.positions[x as usize];
        let dir = (pos(v) - pos(prev)).normalize_or_zero();
        if let Some(x) = straightest(nb.iter().copied().filter(|&x| x != prev), |x| {
            dir.dot((pos(x) - pos(v)).normalize_or_zero())
        }) {
            return Some((v, x, true));
        }
        // The line ends at an n-gon: carry on from the vertex straight
        // across it, along the edge that leaves it straight on.
        let mut across: Option<(f64, u32, u32)> = None;
        for &pi in self.vert_polys(m, v).iter() {
            let pv = &m.polygons[pi as usize].verts;
            let n = pv.len();
            if n <= 4 || pv.contains(&prev) {
                continue;
            }
            let at = pv.iter().position(|&x| x == v).unwrap();
            for (k, &w) in pv.iter().enumerate() {
                // Not v itself or its two neighbours on the n-gon.
                let gap = (k + n - at) % n;
                if gap < 2 || gap > n - 2 {
                    continue;
                }
                let to = (pos(w) - pos(v)).normalize_or_zero();
                let score = dir.dot(to);
                if score < JUMP_COS {
                    continue;
                }
                let Some(x) = straightest(
                    self.nbrs[w as usize]
                        .iter()
                        .copied()
                        .filter(|x| !pv.contains(x) && !self.is_boundary(w, *x)),
                    |x| to.dot((pos(x) - pos(w)).normalize_or_zero()),
                ) else {
                    continue;
                };
                if across.is_none_or(|b| score > b.0) {
                    across = Some((score, w, x));
                }
            }
        }
        across.map(|(_, w, x)| (w, x, true))
    }

    fn vert_polys(&self, m: &EditMesh, v: u32) -> BTreeSet<u32> {
        self.nbrs[v as usize]
            .iter()
            .flat_map(|&x| self.polys(v, x).iter().copied())
            .filter(|&p| m.polygons[p as usize].verts.contains(&v))
            .collect()
    }
}

/// A loop passes a vertex that doesn't have four edges only along an edge
/// within 30° of straight on, and crosses an n-gon only towards a vertex
/// within 20° of straight on.
const STRAIGHT_COS: f64 = 0.866_025_403_784_438_6;
const JUMP_COS: f64 = 0.939_692_620_785_908_4;

/// The candidate with the highest score, if it is straight enough and it
/// is the only candidate that is: with a second edge inside the limit there
/// is no clear way on.
fn straightest(cands: impl Iterator<Item = u32>, score: impl Fn(u32) -> f64) -> Option<u32> {
    let mut all: Vec<(f64, u32)> = cands.map(|x| (score(x), x)).collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let best = *all.first()?;
    if best.0 < STRAIGHT_COS || all.get(1).is_some_and(|s| s.0 >= STRAIGHT_COS) {
        return None;
    }
    Some(best.1)
}

fn check_edge(m: &EditMesh, adj: &Adj, a: u32, b: u32) -> Result<(), Refusal> {
    let n = m.positions.len() as u32;
    if a >= n || b >= n || a == b || adj.polys(a, b).is_empty() {
        return Err(Refusal::new(format!("{a}-{b} is not an edge of this mesh")));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Test counters: adjacency builds and loop-walk steps.
    static COUNTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Take (and reset) this thread's counters.
#[cfg(test)]
pub(super) fn take_counts() -> (usize, usize) {
    COUNTS.with(|c| c.replace((0, 0)))
}

fn count(builds: usize, steps: usize) {
    #[cfg(test)]
    COUNTS.with(|c| {
        let (b, s) = c.get();
        c.set((b + builds, s + steps));
    });
    let _ = (builds, steps);
}

/// The edge loop through the edge `a`-`b`, in walk order (each edge as a
/// sorted pair, the given edge first among them in loop order). A closed
/// loop lists every edge once.
pub fn edge_loop(mesh: &EditMesh, a: u32, b: u32) -> Result<Vec<[u32; 2]>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    count(1, 0);
    check_edge(mesh, &adj, a, b)?;
    Ok(walk_loop(mesh, &adj, a, b))
}

/// The edge loops through several edges, one after another (each as
/// [`edge_loop`] gives it). The mesh is checked and its adjacency built
/// once; a seed already on a loop found earlier is not walked again, and
/// seeds that are not edges of the mesh are skipped.
pub fn edge_loops(mesh: &EditMesh, seeds: &[[u32; 2]]) -> Result<Vec<[u32; 2]>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    count(1, 0);
    let mut done: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for &[a, b] in seeds {
        if done.contains(&ekey(a, b)) || check_edge(mesh, &adj, a, b).is_err() {
            continue;
        }
        let l = walk_loop(mesh, &adj, a, b);
        done.extend(l.iter().map(|&[x, y]| (x, y)));
        out.extend(l);
    }
    Ok(out)
}

/// The edge ring through the edge `a`-`b`: the edges "parallel" to it,
/// found by crossing each quad to its opposite edge, in walk order. The
/// ring goes on across corners of the object and stops at a polygon that
/// is not a quad, at an open boundary, or when it closes.
pub fn edge_ring(mesh: &EditMesh, a: u32, b: u32) -> Result<Vec<[u32; 2]>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    count(1, 0);
    check_edge(mesh, &adj, a, b)?;
    Ok(walk_ring(mesh, &adj, a, b))
}

/// The edge rings through several edges, one after another (each as
/// [`edge_ring`] gives it). The mesh is checked and its adjacency built
/// once; a seed already on a ring found earlier is not walked again, and
/// seeds that are not edges of the mesh are skipped.
pub fn edge_rings(mesh: &EditMesh, seeds: &[[u32; 2]]) -> Result<Vec<[u32; 2]>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    count(1, 0);
    let mut done: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for &[a, b] in seeds {
        if done.contains(&ekey(a, b)) || check_edge(mesh, &adj, a, b).is_err() {
            continue;
        }
        let r = walk_ring(mesh, &adj, a, b);
        done.extend(r.iter().map(|&[x, y]| (x, y)));
        out.extend(r);
    }
    Ok(out)
}

/// The ring through the (checked) edge `a`-`b`.
fn walk_ring(mesh: &EditMesh, adj: &Adj, a: u32, b: u32) -> Vec<[u32; 2]> {
    let start = ekey(a, b);
    let mut seen: BTreeSet<(u32, u32)> = BTreeSet::from([start]);
    // Cross polygon `p` from the edge `e`: the opposite edge, if `p` is a quad.
    let opposite = |p: u32, e: (u32, u32)| -> Option<(u32, u32)> {
        let v = &mesh.polygons[p as usize].verts;
        if v.len() != 4 {
            return None;
        }
        let rest: Vec<u32> = v
            .iter()
            .copied()
            .filter(|&x| x != e.0 && x != e.1)
            .collect();
        (rest.len() == 2).then(|| ekey(rest[0], rest[1]))
    };
    let mut sides: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut closed = false;
    for &first in adj.polys(a, b) {
        if closed {
            break;
        }
        let (mut e, mut p) = (start, first);
        let mut out = Vec::new();
        loop {
            count(0, 1);
            let Some(o) = opposite(p, e) else { break };
            if o == start {
                closed = true;
                break;
            }
            if !seen.insert(o) {
                break;
            }
            out.push(o);
            let Some(&q) = adj.polys(o.0, o.1).iter().find(|&&q| q != p) else {
                break;
            };
            e = o;
            p = q;
        }
        sides.push(out);
    }
    let mut out: Vec<[u32; 2]> = Vec::new();
    if let Some(back) = sides.get(1) {
        out.extend(back.iter().rev().map(|&(x, y)| [x, y]));
    }
    out.push([start.0, start.1]);
    if let Some(fwd) = sides.first() {
        out.extend(fwd.iter().map(|&(x, y)| [x, y]));
    }
    out
}

/// The loop through the (checked) edge `a`-`b`.
fn walk_loop(mesh: &EditMesh, adj: &Adj, a: u32, b: u32) -> Vec<[u32; 2]> {
    let start = ekey(a, b);
    let mut seen: BTreeSet<(u32, u32)> = BTreeSet::from([start]);
    // Walk forward from b, then backward from a.
    let walk = |from: u32, to: u32, seen: &mut BTreeSet<(u32, u32)>| -> (Vec<(u32, u32)>, bool) {
        let (mut prev, mut v) = (from, to);
        let mut out = Vec::new();
        loop {
            count(0, 1);
            let Some((from, x)) = adj.next(mesh, prev, v) else {
                return (out, false);
            };
            let k = ekey(from, x);
            if k == start {
                return (out, true);
            }
            if !seen.insert(k) {
                return (out, false);
            }
            out.push(k);
            prev = from;
            v = x;
        }
    };
    let (fwd, closed) = walk(a, b, &mut seen);
    let back = if closed {
        Vec::new()
    } else {
        walk(b, a, &mut seen).0
    };
    let mut out: Vec<[u32; 2]> = back.iter().rev().map(|&(x, y)| [x, y]).collect();
    out.push([start.0, start.1]);
    out.extend(fwd.iter().map(|&(x, y)| [x, y]));
    out
}

#[derive(PartialEq)]
struct Node(f64, u32);
impl Eq for Node {}
impl PartialOrd for Node {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Node {
    /// Min-heap on distance, then on the vertex index.
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then_with(|| o.1.cmp(&self.1))
    }
}

/// Shortest vertex path from `from` to `to` along edges (by length),
/// including both ends. Refused if they are not connected.
pub fn shortest_path(mesh: &EditMesh, from: u32, to: u32) -> Result<Vec<u32>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    let n = mesh.positions.len();
    for v in [from, to] {
        if v as usize >= n || adj.nbrs[v as usize].is_empty() {
            return Err(Refusal::new(format!("Vertex {v} is not in this mesh")));
        }
    }
    let (dist, prev) = dijkstra(mesh, &adj, &[from], Some(to));
    if !dist[to as usize].is_finite() {
        return Err(Refusal::new(
            "There is no path between them: they are on separate parts",
        ));
    }
    let mut path = vec![to];
    let mut x = to;
    while x != from {
        x = prev[x as usize];
        path.push(x);
    }
    path.reverse();
    Ok(path)
}

/// Dijkstra from several sources; stops early once `target` is settled.
fn dijkstra(
    mesh: &EditMesh,
    adj: &Adj,
    sources: &[u32],
    target: Option<u32>,
) -> (Vec<f64>, Vec<u32>) {
    let n = mesh.positions.len();
    let mut dist = vec![f64::INFINITY; n];
    let mut prev: Vec<u32> = (0..n as u32).collect();
    let mut heap = BinaryHeap::new();
    for &s in sources {
        dist[s as usize] = 0.0;
        heap.push(Node(0.0, s));
    }
    while let Some(Node(d, v)) = heap.pop() {
        if d > dist[v as usize] {
            continue;
        }
        if Some(v) == target {
            break;
        }
        for &x in &adj.nbrs[v as usize] {
            let nd = d + mesh.positions[v as usize].distance(mesh.positions[x as usize]);
            if nd < dist[x as usize] {
                dist[x as usize] = nd;
                prev[x as usize] = v;
                heap.push(Node(nd, x));
            }
        }
    }
    (dist, prev)
}

/// Shortest edge path between two edges: both edges plus the shortest
/// vertex path between their nearest ends. Sorted pairs, in path order.
pub fn shortest_edge_path(
    mesh: &EditMesh,
    from: [u32; 2],
    to: [u32; 2],
) -> Result<Vec<[u32; 2]>, Refusal> {
    check_input(mesh)?;
    let adj = Adj::new(mesh);
    check_edge(mesh, &adj, from[0], from[1])?;
    check_edge(mesh, &adj, to[0], to[1])?;
    let norm = |e: [u32; 2]| {
        let k = ekey(e[0], e[1]);
        [k.0, k.1]
    };
    if norm(from) == norm(to) {
        return Ok(vec![norm(from)]);
    }
    let mut best: Option<(f64, Vec<u32>)> = None;
    for &s in &from {
        let (dist, prev) = dijkstra(mesh, &adj, &[s], None);
        for &t in &to {
            let d = dist[t as usize];
            if d.is_finite() && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                let mut path = vec![t];
                let mut x = t;
                while x != s {
                    x = prev[x as usize];
                    path.push(x);
                }
                path.reverse();
                best = Some((d, path));
            }
        }
    }
    let Some((_, path)) = best else {
        return Err(Refusal::new(
            "There is no path between them: they are on separate parts",
        ));
    };
    let mut out = vec![norm(from)];
    for w in path.windows(2) {
        let e = norm([w[0], w[1]]);
        if !out.contains(&e) {
            out.push(e);
        }
    }
    let t = norm(to);
    if !out.contains(&t) {
        out.push(t);
    }
    // A path that ran along `from` (or `to`) doesn't list it twice.
    Ok(out)
}
