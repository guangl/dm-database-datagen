/// A coprime stride visits each row once without storing a shuffled row vector.
pub(super) struct Permutation {
    stride: usize,
    offset: usize,
}

pub(super) fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Permutation {
    pub(super) fn new(count: usize, seed: u64) -> Self {
        if count < 2 {
            return Self {
                stride: 1,
                offset: 0,
            };
        }
        let mut stride = (mix(seed) as usize % count).max(1);
        while gcd(count, stride) != 1 {
            stride -= 1;
        }
        Self {
            stride,
            offset: mix(seed.wrapping_add(1)) as usize % count,
        }
    }

    pub(super) fn apply(&self, row: usize, count: usize) -> usize {
        ((row as u128 * self.stride as u128 + self.offset as u128) % count as u128) as usize
    }
}
