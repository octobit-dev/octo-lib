//! Handles: numbers that JavaScript holds instead of references to Rust objects.

use crate::Code;

/// At most this many objects live at once, because a handle keeps the slot in 16 bits.
const MAX_SLOTS: usize = 1 << 16;
/// The generation keeps 15 bits, so every handle is a positive `i32`.
const MAX_GENERATION: u16 = 0x7fff;

/// Objects stored by handle. A handle is a slot index plus the slot's generation, which goes
/// up whenever the slot is freed. A freed or made-up handle finds an empty slot or a newer
/// generation and gets [`Code::InvalidHandle`], never another object.
pub(crate) struct Table<T> {
    slots: Vec<Slot<T>>,
    free: Vec<usize>,
}

struct Slot<T> {
    generation: u16,
    value: Option<T>,
}

impl<T> Table<T> {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    /// Stores `value` and returns its handle.
    pub(crate) fn insert(&mut self, value: T) -> Result<i32, Code> {
        if let Some(index) = self.free.pop()
            && let Some(slot) = self.slots.get_mut(index)
        {
            slot.value = Some(value);
            return Ok(handle(index, slot.generation));
        }
        if self.slots.len() >= MAX_SLOTS {
            return Err(Code::OutOfMemory);
        }
        self.slots.try_reserve(1).map_err(|_| Code::OutOfMemory)?;
        // Room for every slot, so that freeing an object never needs memory.
        let missing = self.slots.len() + 1 - self.free.len();
        self.free
            .try_reserve(missing)
            .map_err(|_| Code::OutOfMemory)?;
        self.slots.push(Slot {
            generation: 1,
            value: Some(value),
        });
        Ok(handle(self.slots.len() - 1, 1))
    }

    pub(crate) fn get(&self, handle: i32) -> Result<&T, Code> {
        let (index, generation) = split(handle)?;
        self.slots
            .get(index)
            .filter(|slot| slot.generation == generation)
            .and_then(|slot| slot.value.as_ref())
            .ok_or(Code::InvalidHandle)
    }

    pub(crate) fn get_mut(&mut self, handle: i32) -> Result<&mut T, Code> {
        let (index, generation) = split(handle)?;
        self.slots
            .get_mut(index)
            .filter(|slot| slot.generation == generation)
            .and_then(|slot| slot.value.as_mut())
            .ok_or(Code::InvalidHandle)
    }

    /// Every object.
    #[cfg(feature = "editor")]
    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|slot| slot.value.as_mut())
    }

    /// Removes the object and makes its handle invalid.
    pub(crate) fn remove(&mut self, handle: i32) -> Result<T, Code> {
        let (index, generation) = split(handle)?;
        let slot = self
            .slots
            .get_mut(index)
            .filter(|slot| slot.generation == generation)
            .ok_or(Code::InvalidHandle)?;
        let value = slot.value.take().ok_or(Code::InvalidHandle)?;
        slot.generation = if slot.generation == MAX_GENERATION {
            1
        } else {
            slot.generation + 1
        };
        self.free.push(index);
        Ok(value)
    }
}

fn handle(index: usize, generation: u16) -> i32 {
    (i32::from(generation) << 16) | index as i32
}

fn split(handle: i32) -> Result<(usize, u16), Code> {
    let generation = u16::try_from(handle >> 16).map_err(|_| Code::InvalidHandle)?;
    Ok(((handle & 0xffff) as usize, generation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_find_their_objects() {
        let mut table = Table::new();
        let a = table.insert("a").unwrap();
        let b = table.insert("b").unwrap();

        assert!(a > 0 && b > 0 && a != b);
        assert_eq!(table.get(a), Ok(&"a"));
        assert_eq!(table.get(b), Ok(&"b"));
        *table.get_mut(b).unwrap() = "c";
        assert_eq!(table.remove(b), Ok("c"));
    }

    #[test]
    fn freed_and_made_up_handles_are_invalid() {
        let mut table = Table::new();
        let old = table.insert(1).unwrap();
        table.remove(old).unwrap();
        let new = table.insert(2).unwrap();

        // The slot is reused with a new generation.
        assert_ne!(old, new);
        assert_eq!(table.get(old), Err(Code::InvalidHandle));
        assert_eq!(table.remove(old), Err(Code::InvalidHandle));
        assert_eq!(table.get(new), Ok(&2));
        for made_up in [0, -1, 5, new + 1, i32::MAX, i32::MIN] {
            assert_eq!(table.get(made_up), Err(Code::InvalidHandle));
        }
    }

    #[test]
    fn generations_wrap_but_stay_positive() {
        let mut table = Table::new();
        let mut last = 0;
        for i in 0..70_000 {
            last = table.insert(i).unwrap();
            assert!(last > 0);
            table.remove(last).unwrap();
        }
        assert_eq!(table.get(last), Err(Code::InvalidHandle));
    }
}
