//! Running out of memory where an allocation cannot fail.
//!
//! Buffers that grow with the input are allocated with `try_reserve` and give a typed error.
//! Maps, strings, small lists and the buffers inside the compression crates cannot do that:
//! without memory they abort. On WebAssembly, where memory ends early, that would leave the
//! module broken for every later call, so code asks for [`room`] before such allocations.

/// There is not enough memory for what comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfMemory;

/// Room for a handful of small lists, strings and map nodes.
#[cfg(target_family = "wasm")]
const SMALL: u64 = 64 << 10;

/// Checks that memory has room for small allocations that nobody checks: some, 64 KiB
/// together, and for each of `parts`, a number of items and the bytes for one of them. Only
/// on WebAssembly: other systems hand out memory that they may not have, so the answer would
/// say little.
#[cfg_attr(not(target_family = "wasm"), allow(clippy::unnecessary_wraps))]
pub(crate) fn room(parts: &[(usize, usize)]) -> Result<(), OutOfMemory> {
    #[cfg(target_family = "wasm")]
    {
        // An address has 32 bits, so this does not overflow.
        let bytes = parts.iter().fold(SMALL, |sum, &(count, size)| {
            sum + count as u64 * size as u64
        });
        let mut block: Vec<u8> = Vec::new();
        usize::try_from(bytes)
            .ok()
            .and_then(|bytes| block.try_reserve_exact(bytes).ok())
            .ok_or(OutOfMemory)?;
        // Without this the compiler removes the allocation.
        std::hint::black_box(&mut block);
    }
    let _ = parts;
    Ok(())
}

/// Appends to a list that may grow long.
#[cfg(feature = "octo")]
pub(crate) fn push<T>(list: &mut Vec<T>, item: T) -> Result<(), OutOfMemory> {
    list.try_reserve(1).map_err(|_| OutOfMemory)?;
    list.push(item);
    Ok(())
}
