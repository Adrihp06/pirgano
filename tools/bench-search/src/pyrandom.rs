//! CPython-compatible MT19937 helpers, so seeded sampling, shuffle and bootstrap
//! intervals match the Python benchmark scripts bit for bit.

const N: usize = 624;
const M: usize = 397;

#[derive(Clone)]
pub struct PyRandom {
    mt: [u32; N],
    index: usize,
}

impl PyRandom {
    pub fn new(seed: i64) -> Self {
        let mut value = seed.unsigned_abs();
        let mut key = Vec::new();
        while value > 0 {
            key.push((value & 0xffff_ffff) as u32);
            value >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut random = Self {
            mt: Self::init_genrand(19650218),
            index: N,
        };
        random.init_by_array(&key);
        random
    }

    fn init_genrand(seed: u32) -> [u32; N] {
        let mut mt = [0u32; N];
        mt[0] = seed;
        for i in 1..N {
            mt[i] = 1812433253u32
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        mt
    }

    fn init_by_array(&mut self, key: &[u32]) {
        let mut mt = Self::init_genrand(19650218);
        let mut i = 1usize;
        let mut j = 0usize;
        for _ in 0..N.max(key.len()) {
            mt[i] = (mt[i] ^ ((mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1664525)))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                mt[0] = mt[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..N - 1 {
            mt[i] = (mt[i] ^ ((mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1566083941)))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                mt[0] = mt[N - 1];
                i = 1;
            }
        }
        mt[0] = 0x8000_0000;
        self.mt = mt;
        self.index = N;
    }

    fn twist(&mut self) {
        for i in 0..N {
            let y = (self.mt[i] & 0x8000_0000) | (self.mt[(i + 1) % N] & 0x7fff_ffff);
            self.mt[i] = self.mt[(i + M) % N] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
        }
        self.index = 0;
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.index >= N {
            self.twist();
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    pub fn getrandbits(&mut self, k: u32) -> u64 {
        if k == 0 {
            return 0;
        }
        if k <= 32 {
            return (self.next_u32() >> (32 - k)) as u64;
        }
        let mut value = 0u64;
        let words = k.div_ceil(32);
        for i in 0..words {
            let word = self.next_u32() as u64;
            let remaining = k - i * 32;
            let mask = if remaining >= 32 {
                u64::from(u32::MAX)
            } else {
                (1u64 << remaining) - 1
            };
            value |= (word & mask) << (i * 32);
        }
        value
    }

    pub fn random(&mut self) -> f64 {
        let a = self.next_u32() >> 5;
        let b = self.next_u32() >> 6;
        (f64::from(a) * 67_108_864.0 + f64::from(b)) / 9_007_199_254_740_992.0
    }

    pub fn randbelow(&mut self, n: usize) -> usize {
        if n <= 1 {
            if n == 0 {
                return 0;
            }
            // Python's _randbelow(1) still draws one bit and rejects 1.
            let bits = n.ilog2() + ((n & (n - 1)) != 0) as u32;
            let bits = bits.max(1);
            loop {
                let r = self.getrandbits(bits) as usize;
                if r < n {
                    return r;
                }
            }
        }
        let bits = usize::BITS - n.leading_zeros();
        loop {
            let r = self.getrandbits(bits) as usize;
            if r < n {
                return r;
            }
        }
    }

    pub fn shuffle<T>(&mut self, values: &mut [T]) {
        for i in (1..values.len()).rev() {
            let j = self.randbelow(i + 1);
            values.swap(i, j);
        }
    }

    /// Python's random.sample(population, k) for the pool-based branch used by
    /// the benchmark sizes, returning selected indices in selection order.
    pub fn sample_indices(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut pool: Vec<usize> = (0..n).collect();
        let mut result = Vec::with_capacity(k);
        for i in 0..k {
            let j = self.randbelow(n - i);
            result.push(pool[j]);
            pool[j] = pool[n - i - 1];
        }
        result
    }

    pub fn choices_indices(&mut self, n: usize, k: usize) -> Vec<usize> {
        (0..k)
            .map(|_| (self.random() * n as f64).floor() as usize)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::PyRandom;

    #[test]
    fn matches_python_seeds() {
        let mut r = PyRandom::new(1);
        assert_eq!(
            (0..5).map(|_| r.next_u32()).collect::<Vec<_>>(),
            vec![577090037, 2444712010, 3639700191, 3445702192, 3280387012]
        );
        let mut r = PyRandom::new(0);
        assert_eq!(
            (0..5).map(|_| r.next_u32()).collect::<Vec<_>>(),
            vec![3626764237, 1654615998, 3255389356, 3823568514, 1806341205]
        );
        let mut r = PyRandom::new(42);
        assert_eq!(
            (0..3).map(|_| r.next_u32()).collect::<Vec<_>>(),
            vec![2746317213, 478163327, 107420369]
        );
        let mut r = PyRandom::new(-42);
        assert_eq!(r.next_u32(), 2746317213);
        let mut r = PyRandom::new(4_294_967_296);
        assert_eq!(r.next_u32(), 485306839);
        let mut r = PyRandom::new(i64::MAX);
        assert_eq!(r.next_u32(), 1359979423);
    }

    #[test]
    fn matches_python_random_shuffle_and_sample() {
        let mut r = PyRandom::new(0);
        assert!((r.random() - 0.8444218515250481).abs() < 1e-15);
        let mut r = PyRandom::new(1);
        assert!((r.random() - 0.13436424411240122).abs() < 1e-15);
        let mut r = PyRandom::new(1);
        assert_eq!(
            (0..10).map(|_| r.randbelow(10)).collect::<Vec<_>>(),
            vec![2, 9, 1, 4, 1, 7, 7, 7, 6, 3]
        );
        let mut r = PyRandom::new(1);
        let mut ids: Vec<i64> = sorted_intents();
        r.shuffle(&mut ids);
        assert_eq!(ids[..10], [54, 38, 66, 52, 5, 21, 39, 10, 11, 82]);
        let mut r = PyRandom::new(1);
        let names = ["pirgano", "free-search"];
        let picked: Vec<&str> = r
            .sample_indices(2, 2)
            .into_iter()
            .map(|i| names[i])
            .collect();
        assert_eq!(picked, ["pirgano", "free-search"]);
    }

    fn sorted_intents() -> Vec<i64> {
        (1..=100).collect()
    }
}
