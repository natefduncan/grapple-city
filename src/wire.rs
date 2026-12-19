//! Reading and writing the little-endian binary that goes over the network.

use bevy::prelude::*;

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn vec3(&mut self, v: Vec3) {
        v.to_array().into_iter().for_each(|f| self.f32(f));
    }
    pub fn quat(&mut self, q: Quat) {
        q.to_array().into_iter().for_each(|f| self.f32(f));
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    pub fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    /// Refuses NaN and infinity: nothing we send is ever either.
    pub fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_le_bytes).filter(|f| f.is_finite())
    }
    pub fn vec3(&mut self) -> Option<Vec3> {
        Some(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    /// A rotation, normalised; refuses anything too far from unit length to be one.
    pub fn quat(&mut self) -> Option<Quat> {
        let q = Quat::from_array([self.f32()?, self.f32()?, self.f32()?, self.f32()?]);
        (q.length_squared() > 0.5).then(|| q.normalize())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
