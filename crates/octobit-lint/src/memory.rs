//! Lists that grow with the image. They fail instead of aborting when memory runs out: on
//! `wasm32` an abort takes the whole module with it.

use octobit_core::BufferError;

/// Makes lists for an image of one size, whose errors name that size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lists {
    width: u32,
    height: u32,
}

impl Lists {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    fn too_large(self) -> BufferError {
        BufferError::TooLarge {
            width: self.width,
            height: self.height,
        }
    }

    /// Adds `value` to `list`.
    pub(crate) fn push<T>(self, list: &mut Vec<T>, value: T) -> Result<(), BufferError> {
        if list.len() == list.capacity() {
            list.try_reserve(1).map_err(|_| self.too_large())?;
        }
        list.push(value);
        Ok(())
    }

    /// Returns an empty list with room for `len` values.
    pub(crate) fn with_room<T>(self, len: usize) -> Result<Vec<T>, BufferError> {
        let mut list = Vec::new();
        list.try_reserve_exact(len).map_err(|_| self.too_large())?;
        Ok(list)
    }

    /// Returns a copy of `values`.
    pub(crate) fn copy<T: Copy>(self, values: &[T]) -> Result<Vec<T>, BufferError> {
        let mut list = self.with_room(values.len())?;
        list.extend_from_slice(values);
        Ok(list)
    }

    /// Returns `len` times `false`.
    pub(crate) fn flags(self, len: usize) -> Result<Vec<bool>, BufferError> {
        let mut list = self.with_room(len)?;
        list.resize(len, false);
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_that_do_not_fit_are_errors() {
        let lists = Lists::new(3, 2);
        let too_large = BufferError::TooLarge {
            width: 3,
            height: 2,
        };
        assert_eq!(lists.with_room::<u64>(usize::MAX), Err(too_large.clone()));
        assert_eq!(lists.flags(usize::MAX), Err(too_large));
        assert_eq!(lists.flags(2), Ok(vec![false, false]));
        assert_eq!(lists.copy(&[1, 2]), Ok(vec![1, 2]));
        let mut list = Vec::new();
        for i in 0..100 {
            lists.push(&mut list, i).unwrap();
        }
        assert_eq!(list, (0..100).collect::<Vec<_>>());
    }
}
