//! Running out of memory where an allocation cannot fail.
//!
//! Buffers that grow with the input are allocated with `try_reserve` and give a typed error.
//! Maps, strings, small lists and the buffers inside the compression crates cannot do that:
//! without memory they abort. On WebAssembly, where memory ends early, that would leave the
//! module broken for every later call, so code asks for [`room`] before such allocations.

#[cfg(feature = "octo")]
use std::borrow::Cow;

/// There is not enough memory for what comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfMemory;

/// Room for a handful of small lists, strings and map nodes.
#[cfg(target_family = "wasm")]
const SMALL: u64 = 64 << 10;

/// Memory that nothing uses yet. Drop it right before the allocations it is for.
#[derive(Debug)]
pub(crate) struct Room {
    _block: Vec<u8>,
}

/// Checks that memory has room for small allocations that nobody checks: some, 64 KiB
/// together, and for each of `parts`, a number of items and the bytes for one of them. Only
/// on WebAssembly: other systems hand out memory that they may not have, so the answer would
/// say little.
#[cfg(any(feature = "octo", feature = "png"))]
pub(crate) fn room(parts: &[(usize, usize)]) -> Result<(), OutOfMemory> {
    hold(parts).map(drop)
}

/// Sets the memory aside that [`room`] checks, so that it is there later too.
#[cfg_attr(not(target_family = "wasm"), allow(clippy::unnecessary_wraps))]
pub(crate) fn hold(parts: &[(usize, usize)]) -> Result<Room, OutOfMemory> {
    #[cfg(test)]
    failing::check()?;
    #[cfg_attr(not(target_family = "wasm"), allow(unused_mut))]
    let mut block: Vec<u8> = Vec::new();
    #[cfg(target_family = "wasm")]
    {
        // An address has 32 bits, so this does not overflow.
        let bytes = parts.iter().fold(SMALL, |sum, &(count, size)| {
            sum + count as u64 * size as u64
        });
        usize::try_from(bytes)
            .ok()
            .and_then(|bytes| block.try_reserve_exact(bytes).ok())
            .ok_or(OutOfMemory)?;
        // Without this the compiler removes the allocation.
        std::hint::black_box(&mut block);
    }
    let _ = parts;
    Ok(Room { _block: block })
}

/// Makes room for `more` items in a list that may grow long.
#[cfg(feature = "octo")]
pub(crate) fn reserve<T>(list: &mut Vec<T>, more: usize) -> Result<(), OutOfMemory> {
    #[cfg(test)]
    failing::check()?;
    list.try_reserve(more).map_err(|_| OutOfMemory)
}

/// Appends to a list that may grow long.
#[cfg(feature = "octo")]
pub(crate) fn push<T>(list: &mut Vec<T>, item: T) -> Result<(), OutOfMemory> {
    reserve(list, 1)?;
    list.push(item);
    Ok(())
}

/// Returns an empty list with room for `len` items.
#[cfg(feature = "octo")]
pub(crate) fn list<T>(len: usize) -> Result<Vec<T>, OutOfMemory> {
    #[cfg(test)]
    failing::check()?;
    let mut list = Vec::new();
    list.try_reserve_exact(len).map_err(|_| OutOfMemory)?;
    Ok(list)
}

/// Returns a copy of a long list.
#[cfg(feature = "octo")]
pub(crate) fn copy<T: Clone>(items: &[T]) -> Result<Vec<T>, OutOfMemory> {
    let mut copy = list(items.len())?;
    copy.extend_from_slice(items);
    Ok(copy)
}

/// Returns the bytes as a list, copied if they are borrowed.
#[cfg(feature = "octo")]
pub(crate) fn owned(bytes: Cow<'_, [u8]>) -> Result<Vec<u8>, OutOfMemory> {
    match bytes {
        Cow::Owned(bytes) => Ok(bytes),
        Cow::Borrowed(bytes) => copy(bytes),
    }
}

/// Makes checked allocations fail, to test on every system what happens without memory.
#[cfg(test)]
pub(crate) mod failing {
    use std::cell::Cell;

    use super::OutOfMemory;

    thread_local! {
        /// How many allocations still work, and whether only the next one fails.
        static LEFT: Cell<Option<(u64, bool)>> = const { Cell::new(None) };
    }

    /// Lets `count` checked allocations of `f` work. After them one fails, or all do.
    pub(crate) fn after<T>(count: u64, once: bool, f: impl FnOnce() -> T) -> T {
        /// Ends the failures, also when `f` panics: WASI runs all tests in one thread.
        struct End;
        impl Drop for End {
            fn drop(&mut self) {
                LEFT.set(None);
            }
        }
        let _end = End;
        LEFT.set(Some((count, once)));
        f()
    }

    /// Returns how many allocations still work.
    pub(crate) fn left() -> u64 {
        LEFT.get().map_or(0, |(count, _)| count)
    }

    pub(crate) fn check() -> Result<(), OutOfMemory> {
        match LEFT.get() {
            None => Ok(()),
            Some((0, once)) => {
                if once {
                    LEFT.set(None);
                }
                Err(OutOfMemory)
            }
            Some((count, once)) => {
                LEFT.set(Some((count - 1, once)));
                Ok(())
            }
        }
    }
}
