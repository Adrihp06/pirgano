//! The few types of Blood's library the translated reader uses, over `Vec` and slices, with checked indexes.
use std::ops::{Index, IndexMut};

#[derive(Clone, Copy)]
pub struct S<'a>(pub &'a [u8]);
#[derive(Clone, Default)]
pub struct Bytes(pub Vec<u8>);
#[derive(Clone)]
pub struct V<T>(pub Vec<T>);
pub struct A<T, const N: usize>(pub [T; N]);

pub const fn lit(s: &'static str) -> S<'static> {
    S(s.as_bytes())
}

pub trait AsS {
    fn s(&self) -> S<'_>;
}
impl AsS for S<'_> {
    #[inline]
    fn s(&self) -> S<'_> {
        *self
    }
}
impl AsS for Bytes {
    #[inline]
    fn s(&self) -> S<'_> {
        S(&self.0)
    }
}
impl<T: AsS + ?Sized> AsS for &T {
    fn s(&self) -> S<'_> {
        (**self).s()
    }
}
impl AsS for str {
    fn s(&self) -> S<'_> {
        S(self.as_bytes())
    }
}

pub trait Int: Copy {
    fn to_u8(self) -> u8;
    fn to_u32(self) -> u32;
    fn to_u64(self) -> u64;
    fn at(self) -> usize;
}
macro_rules! ints {
    ($($t:ty)*) => {$(
        impl Int for $t {
            #[inline] fn to_u8(self) -> u8 { self as u8 }
            #[inline] fn to_u32(self) -> u32 { self as u32 }
            #[inline] fn to_u64(self) -> u64 { self as u64 }
            #[inline] fn at(self) -> usize { self as usize }
        }
        impl Index<$t> for S<'_> { type Output = u8; #[inline] fn index(&self, i: $t) -> &u8 { &self.0[i as usize] } }
        impl<T> Index<$t> for V<T> { type Output = T; #[inline] fn index(&self, i: $t) -> &T { &self.0[i as usize] } }
        impl<T> IndexMut<$t> for V<T> { #[inline] fn index_mut(&mut self, i: $t) -> &mut T { &mut self.0[i as usize] } }
        impl<T, const N: usize> Index<$t> for A<T, N> { type Output = T; #[inline] fn index(&self, i: $t) -> &T { &self.0[i as usize] } }
    )*};
}
ints!(u8 u16 u32 u64 usize i32);

impl<'a> S<'a> {
    #[inline]
    pub fn s(self) -> S<'a> {
        self
    }
    #[inline]
    pub fn len(self) -> u64 {
        self.0.len() as u64
    }
    #[inline]
    pub fn byte(self, i: u64) -> u8 {
        self.0[i as usize]
    }
    #[inline]
    pub fn sub(self, a: u64, b: u64) -> S<'a> {
        S(if b == u64::MAX { &self.0[a as usize..] } else { &self.0[a as usize..b as usize] })
    }
    #[inline]
    pub fn it(self) -> impl Iterator<Item = u8> + 'a {
        self.0.iter().copied()
    }
    #[inline]
    pub fn eq<T: AsS + ?Sized>(self, o: &T) -> bool {
        self.0 == o.s().0
    }
    pub fn starts_with<T: AsS + ?Sized>(self, o: &T) -> bool {
        self.0.starts_with(o.s().0)
    }
    pub fn ends_with<T: AsS + ?Sized>(self, o: &T) -> bool {
        self.0.ends_with(o.s().0)
    }
}

/// Selectors come from the command line and are checked before; a bad one matches nothing here.
pub fn bad<T>() -> V<T> {
    V::new()
}

impl Bytes {
    pub fn take(&mut self) -> Bytes {
        std::mem::take(self)
    }
    pub fn set(&mut self, b: Bytes) {
        *self = b;
    }
    pub fn new() -> Bytes {
        Bytes(Vec::new())
    }
    pub fn with_capacity(n: u64) -> Bytes {
        Bytes(Vec::with_capacity(n as usize))
    }
    #[inline]
    pub fn len(&self) -> u64 {
        self.0.len() as u64
    }
    #[inline]
    pub fn view_of(&self) -> S<'_> {
        S(&self.0)
    }
    #[inline]
    pub fn view_range(&self, a: u64, b: u64) -> S<'_> {
        S(&self.0[a as usize..b as usize])
    }
    #[inline]
    pub fn byte(&self, i: u64) -> u8 {
        self.0[i as usize]
    }
    #[inline]
    pub fn push_byte(&mut self, b: u8) {
        self.0.push(b);
    }
    #[inline]
    pub fn push_bytes<T: AsS + ?Sized>(&mut self, s: &T) {
        self.0.extend_from_slice(s.s().0);
    }
    #[inline]
    pub fn push_str<T: AsS + ?Sized>(&mut self, s: &T) {
        self.0.extend_from_slice(s.s().0);
    }
    pub fn push_scalar(&mut self, c: u32) {
        let mut b = [0; 4];
        self.0.extend_from_slice(char::from_u32(c).unwrap_or('\u{fffd}').encode_utf8(&mut b).as_bytes());
    }
    pub fn push_u64(&mut self, n: u64) {
        self.0.extend_from_slice(n.to_string().as_bytes());
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn reserve(&mut self, n: u64) {
        self.0.reserve(n as usize);
    }
    pub fn truncate(&mut self, n: u64) {
        self.0.truncate(n as usize);
    }
    pub fn resize(&mut self, n: u64, b: u8) {
        self.0.resize(n as usize, b);
    }
    pub fn copy_within(&mut self, to: u64, from: u64, len: u64) {
        self.0.copy_within(from as usize..(from + len) as usize, to as usize);
    }
    pub fn copy_from_slice(&mut self, to: u64, s: S<'_>, from: u64, len: u64) {
        self.0[to as usize..(to + len) as usize].copy_from_slice(&s.0[from as usize..(from + len) as usize]);
    }
    pub fn eq<T: AsS + ?Sized>(&self, o: &T) -> bool {
        self.0 == o.s().0
    }
}

impl<T> Default for V<T> {
    fn default() -> Self {
        V(Vec::new())
    }
}
impl<T> V<T> {
    pub fn new() -> V<T> {
        V(Vec::new())
    }
    pub fn with_capacity(n: u64) -> V<T> {
        V(Vec::with_capacity(n as usize))
    }
    pub fn filled(n: u64, x: T) -> V<T>
    where
        T: Clone,
    {
        V(vec![x; n as usize])
    }
    #[inline]
    pub fn len(&self) -> u64 {
        self.0.len() as u64
    }
    #[inline]
    pub fn push(&mut self, x: T) {
        self.0.push(x);
    }
    pub fn pop(&mut self) -> Option<T> {
        self.0.pop()
    }
    pub fn truncate(&mut self, n: u64) {
        self.0.truncate(n as usize);
    }
    pub fn insert(&mut self, i: u64, x: T) {
        self.0.insert(i as usize, x);
    }
    pub fn remove(&mut self, i: u64) -> T {
        self.0.remove(i as usize)
    }
    pub fn get(&self, i: u64) -> T
    where
        T: Copy,
    {
        self.0[i as usize]
    }
    pub fn all(&self) -> impl Iterator<Item = T> + '_
    where
        T: Copy,
    {
        self.0.iter().copied()
    }
    pub fn sort_unstable(&mut self)
    where
        T: Ord,
    {
        self.0.sort_unstable();
    }
    pub fn it(&self) -> std::slice::Iter<'_, T> {
        self.0.iter()
    }
}
impl<T, const N: usize> A<T, N> {
    pub fn len(&self) -> u64 {
        N as u64
    }
    pub fn it(&self) -> impl Iterator<Item = T> + '_
    where
        T: Copy,
    {
        self.0.iter().copied()
    }
}

pub fn less<T: AsS + ?Sized, U: AsS + ?Sized>(a: &T, b: &U) -> bool {
    a.s().0 < b.s().0
}
pub fn min(a: u64, b: u64) -> u64 {
    a.min(b)
}
pub fn max(a: u64, b: u64) -> u64 {
    a.max(b)
}
pub fn lossy(s: S<'_>) -> Bytes {
    Bytes(String::from_utf8_lossy(s.0).into_owned().into_bytes())
}
pub fn parse_f64(b: Bytes) -> f64 {
    std::str::from_utf8(&b.0).ok().and_then(|t| t.parse().ok()).unwrap_or(1.0)
}
pub fn siphash13<T: AsS + ?Sized>(k: u64, _: u64, s: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    h.write_u64(k);
    h.write(s.s().0);
    h.finish()
}
#[inline]
pub fn find_byte(s: S<'_>, a: u64, b: u64, c: u8) -> u64 {
    memchr::memchr(c, &s.0[a as usize..b as usize]).map_or(b, |i| a + i as u64)
}
#[inline]
pub fn find_byte3(s: S<'_>, a: u64, b: u64, c: u8, d: u8, e: u8) -> u64 {
    memchr::memchr3(c, d, e, &s.0[a as usize..b as usize]).map_or(b, |i| a + i as u64)
}
pub fn find(s: S<'_>, a: u64, b: u64, needle: S<'_>) -> u64 {
    memchr::memmem::find(&s.0[a as usize..b as usize], needle.0).map_or(b, |i| a + i as u64)
}

pub struct Regex(regex::bytes::Regex);
impl Regex {
    pub fn new(text: &str) -> Regex {
        Regex(regex::bytes::Regex::new(text).expect("regex"))
    }
}
pub fn take<T>(v: &mut V<T>) -> V<T> {
    std::mem::take(v)
}
#[derive(Clone, Copy)]
pub struct Span {
    pub lo: u64,
    pub hi: u64,
}
pub fn is_match(r: &Regex, s: S<'_>) -> bool {
    r.0.is_match(s.0)
}
pub fn find_all(r: &Regex, s: S<'_>) -> V<Span> {
    V(r.0.find_iter(s.0).map(|m| Span { lo: m.start() as u64, hi: m.end() as u64 }).collect())
}
/// Whether a `content` attribute declares an encoding.
pub fn names_charset(s: S<'_>) -> bool {
    crate::page::charset_param(s.0).is_some()
}
