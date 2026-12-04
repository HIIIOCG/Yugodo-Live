//! CPU ray tracing for the fallback baker: a binned-SAH bounding volume
//! hierarchy over the traced triangles.

use glam::Vec3;

#[derive(Clone, Copy, Debug)]
struct Node {
    min: Vec3,
    max: Vec3,
    /// Leaf: first triangle (in `order`); inner: left child (right = left + 1).
    first: u32,
    /// Triangles in a leaf; 0 for inner nodes.
    count: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    /// Triangle indices, leaves point into this.
    order: Vec<u32>,
    /// Vertex 0 and two edges per triangle, in `order` order.
    v0: Vec<Vec3>,
    e1: Vec<Vec3>,
    e2: Vec<Vec3>,
}

/// A ray hit: distance, triangle, barycentrics of vertices 1 and 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub t: f32,
    pub triangle: u32,
    pub u: f32,
    pub v: f32,
}

const BINS: usize = 12;
const LEAF: usize = 4;

fn area(min: Vec3, max: Vec3) -> f32 {
    let d = (max - min).max(Vec3::ZERO);
    2.0 * (d.x * d.y + d.y * d.z + d.z * d.x)
}

impl Bvh {
    /// `positions`: three per triangle.
    pub fn build(positions: &[[f32; 3]]) -> Bvh {
        let n = positions.len() / 3;
        let tri = |i: usize| {
            (
                Vec3::from(positions[3 * i]),
                Vec3::from(positions[3 * i + 1]),
                Vec3::from(positions[3 * i + 2]),
            )
        };
        let mut lo = Vec::with_capacity(n);
        let mut hi = Vec::with_capacity(n);
        let mut centre = Vec::with_capacity(n);
        for i in 0..n {
            let (a, b, c) = tri(i);
            let (l, h) = (a.min(b).min(c), a.max(b).max(c));
            lo.push(l);
            hi.push(h);
            centre.push((l + h) * 0.5);
        }
        let mut order: Vec<u32> = (0..n as u32).collect();
        let mut nodes = Vec::with_capacity(2 * n / LEAF + 1);
        nodes.push(Node {
            min: Vec3::ZERO,
            max: Vec3::ZERO,
            first: 0,
            count: n as u32,
        });
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let (first, count) = (nodes[ni].first as usize, nodes[ni].count as usize);
            let items = &mut order[first..first + count];
            let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            let (mut cmin, mut cmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for &t in items.iter() {
                bmin = bmin.min(lo[t as usize]);
                bmax = bmax.max(hi[t as usize]);
                cmin = cmin.min(centre[t as usize]);
                cmax = cmax.max(centre[t as usize]);
            }
            nodes[ni].min = bmin;
            nodes[ni].max = bmax;
            if count <= LEAF {
                continue;
            }
            // Binned SAH on the widest centroid axis.
            let extent = cmax - cmin;
            let axis = if extent.x >= extent.y && extent.x >= extent.z {
                0
            } else if extent.y >= extent.z {
                1
            } else {
                2
            };
            if extent[axis] <= 1e-12 {
                // All centres equal: split in the middle of the list.
                let mid = count / 2;
                let left = nodes.len();
                nodes.push(Node {
                    min: Vec3::ZERO,
                    max: Vec3::ZERO,
                    first: first as u32,
                    count: mid as u32,
                });
                nodes.push(Node {
                    min: Vec3::ZERO,
                    max: Vec3::ZERO,
                    first: (first + mid) as u32,
                    count: (count - mid) as u32,
                });
                nodes[ni].first = left as u32;
                nodes[ni].count = 0;
                stack.push(left);
                stack.push(left + 1);
                continue;
            }
            let scale = BINS as f32 / extent[axis];
            let bin_of =
                |t: u32| (((centre[t as usize][axis] - cmin[axis]) * scale) as usize).min(BINS - 1);
            let mut bin_n = [0usize; BINS];
            let mut bin_lo = [Vec3::splat(f32::INFINITY); BINS];
            let mut bin_hi = [Vec3::splat(f32::NEG_INFINITY); BINS];
            for &t in items.iter() {
                let b = bin_of(t);
                bin_n[b] += 1;
                bin_lo[b] = bin_lo[b].min(lo[t as usize]);
                bin_hi[b] = bin_hi[b].max(hi[t as usize]);
            }
            let mut right_cost = [0.0f32; BINS];
            let (mut rl, mut rh, mut rn) = (
                Vec3::splat(f32::INFINITY),
                Vec3::splat(f32::NEG_INFINITY),
                0usize,
            );
            for b in (1..BINS).rev() {
                rl = rl.min(bin_lo[b]);
                rh = rh.max(bin_hi[b]);
                rn += bin_n[b];
                right_cost[b] = if rn > 0 {
                    area(rl, rh) * rn as f32
                } else {
                    0.0
                };
            }
            let (mut ll, mut lh, mut ln) = (
                Vec3::splat(f32::INFINITY),
                Vec3::splat(f32::NEG_INFINITY),
                0usize,
            );
            let (mut best, mut split) = (f32::INFINITY, 0usize);
            for b in 0..BINS - 1 {
                ll = ll.min(bin_lo[b]);
                lh = lh.max(bin_hi[b]);
                ln += bin_n[b];
                if ln == 0 || ln == count {
                    continue;
                }
                let cost = area(ll, lh) * ln as f32 + right_cost[b + 1];
                if cost < best {
                    best = cost;
                    split = b;
                }
            }
            let leaf_cost = area(bmin, bmax) * count as f32;
            if best >= leaf_cost && count <= 16 {
                continue;
            }
            let mid = if best.is_finite() {
                // Partition in place.
                let (mut i, mut j) = (0usize, count);
                while i < j {
                    if bin_of(items[i]) <= split {
                        i += 1;
                    } else {
                        j -= 1;
                        items.swap(i, j);
                    }
                }
                i
            } else {
                count / 2
            };
            let left = nodes.len();
            nodes.push(Node {
                min: Vec3::ZERO,
                max: Vec3::ZERO,
                first: first as u32,
                count: mid as u32,
            });
            nodes.push(Node {
                min: Vec3::ZERO,
                max: Vec3::ZERO,
                first: (first + mid) as u32,
                count: (count - mid) as u32,
            });
            nodes[ni].first = left as u32;
            nodes[ni].count = 0;
            stack.push(left);
            stack.push(left + 1);
        }
        let mut v0 = Vec::with_capacity(n);
        let mut e1 = Vec::with_capacity(n);
        let mut e2 = Vec::with_capacity(n);
        for &t in &order {
            let (a, b, c) = tri(t as usize);
            v0.push(a);
            e1.push(b - a);
            e2.push(c - a);
        }
        Bvh {
            nodes,
            order,
            v0,
            e1,
            e2,
        }
    }

    fn slab(node: &Node, origin: Vec3, inv: Vec3, t_max: f32) -> Option<f32> {
        let t0 = (node.min - origin) * inv;
        let t1 = (node.max - origin) * inv;
        let near = t0.min(t1).max_element().max(0.0);
        let far = t0.max(t1).min_element().min(t_max);
        (near <= far).then_some(near)
    }

    fn intersect(&self, k: usize, origin: Vec3, dir: Vec3) -> Option<(f32, f32, f32)> {
        let p = dir.cross(self.e2[k]);
        let det = self.e1[k].dot(p);
        if det.abs() < 1e-14 {
            return None;
        }
        let inv = 1.0 / det;
        let s = origin - self.v0[k];
        let u = s.dot(p) * inv;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = s.cross(self.e1[k]);
        let v = dir.dot(q) * inv;
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = self.e2[k].dot(q) * inv;
        (t > 0.0).then_some((t, u, v))
    }

    fn walk(&self, origin: Vec3, dir: Vec3, t_max: f32, any: bool) -> Option<Hit> {
        self.walk_skipping(origin, dir, t_max, any, None, 0.5)
    }

    /// `skip`: per triangle, w > 0.5 means the ray passes through it (w
    /// below 1.5 with `above` -1.5: only sheers are hit, raster.rs).
    fn walk_skipping(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_max: f32,
        any: bool,
        skip: Option<&[[f32; 4]]>,
        above: f32,
    ) -> Option<Hit> {
        if self.order.is_empty() {
            return None;
        }
        let inv = Vec3::ONE / dir;
        let mut best: Option<Hit> = None;
        let mut limit = t_max;
        let mut stack = [0u32; 64];
        let mut top = 1usize;
        while top > 0 {
            top -= 1;
            let node = &self.nodes[stack[top] as usize];
            if Self::slab(node, origin, inv, limit).is_none() {
                continue;
            }
            if node.count > 0 {
                for k in node.first as usize..(node.first + node.count) as usize {
                    if skip.is_some_and(|s| {
                        s.get(self.order[k] as usize).is_some_and(|f| {
                            if above < 0.0 {
                                f[3] < -above
                            } else {
                                f[3] > above
                            }
                        })
                    }) {
                        continue;
                    }
                    if let Some((t, u, v)) = self.intersect(k, origin, dir)
                        && t < limit
                    {
                        limit = t;
                        best = Some(Hit {
                            t,
                            triangle: self.order[k],
                            u,
                            v,
                        });
                        if any {
                            return best;
                        }
                    }
                }
            } else {
                // Visit the nearer child first.
                let (l, r) = (node.first, node.first + 1);
                let dl = Self::slab(&self.nodes[l as usize], origin, inv, limit);
                let dr = Self::slab(&self.nodes[r as usize], origin, inv, limit);
                match (dl, dr) {
                    (Some(a), Some(b)) => {
                        let (near, far) = if a <= b { (l, r) } else { (r, l) };
                        if top + 2 <= stack.len() {
                            stack[top] = far;
                            stack[top + 1] = near;
                            top += 2;
                        }
                    }
                    (Some(_), None) => {
                        stack[top] = l;
                        top += 1;
                    }
                    (None, Some(_)) => {
                        stack[top] = r;
                        top += 1;
                    }
                    (None, None) => {}
                }
            }
        }
        best
    }

    /// Closest hit along a unit ray.
    pub fn closest(&self, origin: Vec3, dir: Vec3, t_max: f32) -> Option<Hit> {
        self.walk(origin, dir, t_max, false)
    }

    /// Whether anything is hit before `t_max`.
    pub fn occluded(&self, origin: Vec3, dir: Vec3, t_max: f32) -> bool {
        self.walk(origin, dir, t_max, true).is_some()
    }

    /// [`Bvh::occluded`] by the triangles that cast shadows (`face` w 0).
    pub fn shadowed(&self, origin: Vec3, dir: Vec3, t_max: f32, face: &[[f32; 4]]) -> bool {
        self.walk_skipping(origin, dir, t_max, true, Some(face), 0.5)
            .is_some()
    }

    /// Closest sheer triangle (`face` w from 1.5, raster.rs `sheer_code`).
    pub fn closest_sheer(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_max: f32,
        face: &[[f32; 4]],
    ) -> Option<Hit> {
        self.walk_skipping(origin, dir, t_max, false, Some(face), -1.5)
    }

    /// Closest triangle that is not sheer.
    pub fn closest_solid(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_max: f32,
        face: &[[f32; 4]],
    ) -> Option<Hit> {
        self.walk_skipping(origin, dir, t_max, false, Some(face), 1.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soup(n: usize) -> Vec<[f32; 3]> {
        // Pseudo-random small triangles in a 10 m cube.
        let mut s = 12345u32;
        let mut r = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut out = Vec::new();
        for _ in 0..n {
            let c = Vec3::new(r(), r(), r()) * 10.0;
            for _ in 0..3 {
                out.push((c + Vec3::new(r() - 0.5, r() - 0.5, r() - 0.5)).to_array());
            }
        }
        out
    }

    #[test]
    fn matches_brute_force() {
        let p = soup(2000);
        let bvh = Bvh::build(&p);
        let brute = Bvh {
            nodes: vec![Node {
                min: Vec3::splat(-1e9),
                max: Vec3::splat(1e9),
                first: 0,
                count: (p.len() / 3) as u32,
            }],
            ..Bvh::build(&p)
        };
        let mut s = 99u32;
        let mut r = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        for _ in 0..500 {
            let o = Vec3::new(r(), r(), r()) * 12.0 - 1.0;
            let d = (Vec3::new(r(), r(), r()) - 0.5).normalize();
            let a = bvh.closest(o, d, 1e9).map(|h| (h.t * 1e4).round());
            let b = brute.closest(o, d, 1e9).map(|h| (h.t * 1e4).round());
            assert_eq!(a, b);
            assert_eq!(bvh.occluded(o, d, 3.0), brute.occluded(o, d, 3.0));
        }
    }
}
