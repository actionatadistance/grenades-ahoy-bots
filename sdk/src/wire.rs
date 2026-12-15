//! The bytes a `.wasm` bot and the engine pass each other: views in,
//! orders and queries out. Little-endian, fields in declaration order, no
//! framing — both sides are built from this file, so they always agree.
//! (A bot compiled into the engine never touches it.)

use glam::{Vec2, Vec3};

pub trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn take(inp: &mut &[u8]) -> Option<Self>;
}

pub fn encode<T: Wire>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    v.put(&mut out);
    out
}

pub fn decode<T: Wire>(mut bytes: &[u8]) -> Option<T> {
    T::take(&mut bytes)
}

fn bytes<const N: usize>(inp: &mut &[u8]) -> Option<[u8; N]> {
    let (head, rest) = inp.split_first_chunk::<N>()?;
    *inp = rest;
    Some(*head)
}

macro_rules! num {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn take(inp: &mut &[u8]) -> Option<Self> {
                bytes(inp).map(<$t>::from_le_bytes)
            }
        }
    )*};
}
num!(u8, u32, u64, i32, f32);

impl Wire for usize {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out)
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        u64::take(inp).map(|v| v as usize)
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self as u8)
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        u8::take(inp).map(|b| b != 0)
    }
}

impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        self.as_bytes().to_vec().put(out)
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        String::from_utf8(Vec::<u8>::take(inp)?).ok()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        for v in self {
            v.put(out);
        }
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        let n = u32::take(inp)? as usize;
        // Every element is at least a byte: a bogus length can't make us
        // reserve more than is there.
        let mut v = Vec::with_capacity(n.min(inp.len()));
        for _ in 0..n {
            v.push(T::take(inp)?);
        }
        Some(v)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(v) => {
                out.push(1);
                v.put(out)
            }
        }
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        match u8::take(inp)? {
            0 => Some(None),
            1 => Some(Some(T::take(inp)?)),
            _ => None,
        }
    }
}

impl<T: Wire, const N: usize> Wire for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for v in self {
            v.put(out);
        }
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        let v: Vec<T> = (0..N).map(|_| T::take(inp)).collect::<Option<_>>()?;
        v.try_into().ok()
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        Some((A::take(inp)?, B::take(inp)?))
    }
}

impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
        self.2.put(out);
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        Some((A::take(inp)?, B::take(inp)?, C::take(inp)?))
    }
}

impl Wire for Vec2 {
    fn put(&self, out: &mut Vec<u8>) {
        self.x.put(out);
        self.y.put(out);
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        Some(Vec2::new(f32::take(inp)?, f32::take(inp)?))
    }
}

impl Wire for Vec3 {
    fn put(&self, out: &mut Vec<u8>) {
        self.x.put(out);
        self.y.put(out);
        self.z.put(out);
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        Some(Vec3::new(f32::take(inp)?, f32::take(inp)?, f32::take(inp)?))
    }
}

/// `Wire` for a struct, field by field.
macro_rules! wire_struct {
    ($t:ident { $($f:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                $(self.$f.put(out);)*
            }
            fn take(inp: &mut &[u8]) -> Option<Self> {
                Some(Self { $($f: $crate::wire::Wire::take(inp)?),* })
            }
        }
    };
}

/// `Wire` for a field-less enum, as its variant's index.
macro_rules! wire_enum {
    ($t:ident { $($v:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                let all = [$($t::$v),*];
                out.push(all.iter().position(|v| v == self).unwrap() as u8);
            }
            fn take(inp: &mut &[u8]) -> Option<Self> {
                [$($t::$v),*].get(u8::take(inp)? as usize).copied()
            }
        }
    };
}

pub(crate) use {wire_enum, wire_struct};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        type T = ((Vec<Option<Vec3>>, String), [f32; 2], bool);
        let v: T = ((vec![None, Some(Vec3::new(1.0, -2.5, 3.0))], "anvil".into()), [0.5, 9.0], true);
        assert_eq!(decode::<T>(&encode(&v)), Some(v));
    }

    #[test]
    fn truncated_is_none() {
        let b = encode(&vec![1u32, 2, 3]);
        assert_eq!(decode::<Vec<u32>>(&b[..b.len() - 1]), None);
    }
}
