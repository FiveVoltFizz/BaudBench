//! Append-only summary tree. Any index range is answered from O(log n) nodes, so
//! drawing a pixel column costs the same for a millisecond as for a day.

const FAN: usize = 16;

pub trait Summary: Copy {
    type Leaf: Copy;
    fn lift(leaf: Self::Leaf) -> Self;
    fn merge(self, other: Self) -> Self;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinMax(pub u16, pub u16);
impl Summary for MinMax {
    type Leaf = u16;
    fn lift(v: u16) -> Self {
        Self(v, v)
    }
    fn merge(self, o: Self) -> Self {
        Self(self.0.min(o.0), self.1.max(o.1))
    }
}

/// Union of the bits that toggled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnyBits(pub u32);
impl Summary for AnyBits {
    type Leaf = u32;
    fn lift(v: u32) -> Self {
        Self(v)
    }
    fn merge(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }
}

pub struct Pyramid<S: Summary> {
    leaves: Vec<S::Leaf>,
    /// `levels[k][i]` summarises leaves `i * 16^(k+1) ..`; complete blocks only.
    levels: Vec<Vec<S>>,
}

impl<S: Summary> Default for Pyramid<S> {
    fn default() -> Self {
        Self { leaves: Vec::new(), levels: Vec::new() }
    }
}

impl<S: Summary> Pyramid<S> {
    pub fn leaves(&self) -> &[S::Leaf] {
        &self.leaves
    }

    pub fn push(&mut self, leaf: S::Leaf) {
        self.leaves.push(leaf);
        let mut n = self.leaves.len();
        let mut k = 0;
        while n.is_multiple_of(FAN) {
            let node = if k == 0 {
                self.leaves[n - FAN..].iter().map(|&l| S::lift(l)).reduce(S::merge)
            } else {
                self.levels[k - 1][n - FAN..].iter().copied().reduce(S::merge)
            };
            if self.levels.len() == k {
                self.levels.push(Vec::new());
            }
            self.levels[k].extend(node);
            n = self.levels[k].len();
            k += 1;
        }
    }

    pub fn query(&self, range: std::ops::Range<usize>) -> Option<S> {
        let (mut a, mut b) = (range.start, range.end.min(self.leaves.len()));
        let mut acc: Option<S> = None;
        let mut add = |s: S| acc = Some(acc.map_or(s, |x| x.merge(s)));
        let mut k = 0;
        while a < b {
            let at = |i: usize| if k == 0 { S::lift(self.leaves[i]) } else { self.levels[k - 1][i] };
            let summarised = self.levels.get(k).map_or(0, |l| l.len() * FAN);
            while a < b && (a % FAN != 0 || a >= summarised) {
                add(at(a));
                a += 1;
            }
            while a < b && (b % FAN != 0 || b > summarised) {
                b -= 1;
                add(at(b));
            }
            a /= FAN;
            b /= FAN;
            k += 1;
        }
        acc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_brute_force() {
        let mut p = Pyramid::<MinMax>::default();
        let mut x = 12345u32;
        for n in 0..5000usize {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            p.push((x >> 16) as u16);
            if n % 97 == 0 || n == 4095 || n == 4096 {
                let (mut a, mut b) = (x as usize % (n + 1), (x >> 7) as usize % (n + 2));
                if a > b {
                    std::mem::swap(&mut a, &mut b);
                }
                let want = p.leaves()[a..b.min(n + 1)].iter().map(|&v| MinMax::lift(v)).reduce(MinMax::merge);
                assert_eq!(p.query(a..b), want, "{a}..{b} of {}", n + 1);
                let all = p.leaves().iter().map(|&v| MinMax::lift(v)).reduce(MinMax::merge);
                assert_eq!(p.query(0..n + 1), all);
            }
        }
    }
}
