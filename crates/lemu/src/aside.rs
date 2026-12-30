//! What a machine keeps next to its state.

use std::ops::{Deref, DerefMut};

/// Something computed from the state or meant for the host. It is not part of
/// the state: a copy starts without it, and all of them are equal.
#[derive(Default)]
pub(crate) struct Aside<T>(T);

impl<T: Default> Clone for Aside<T> {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl<T> PartialEq for Aside<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl<T> Deref for Aside<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T> DerefMut for Aside<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}
