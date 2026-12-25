//! The functions JavaScript calls. Each one borrows the instance state, calls the method of the
//! same name in `state.rs` or its submodules and turns an error into its negative [`Code`].
//! The buffer functions here are in every module; `canvas`, `document` and `editor` hold the
//! functions of one feature each.
//!
//! Addresses are `u32` and 0 means failure, because no buffer starts at address 0. Everything
//! else returns `i32`: a handle, a count or a length when it is 0 or more, a [`Code`] below 0.
//! After a crash `octo_output_len` tells the two reasons for an address of 0 apart.

// SAFETY: `#[unsafe(no_mangle)]` is unsafe because two exported symbols with one name would
// clash. Every symbol here and in the submodules starts with `octo_`, which nothing else in the
// program uses, and each name is defined once. This attribute is the only unsafe code in the
// crate; there are no unsafe blocks.
#![allow(unsafe_code)]

use std::cell::RefCell;

use crate::Code;
use crate::state::{SMALL, State, room};

#[cfg(feature = "canvas")]
mod canvas;
#[cfg(feature = "document")]
mod document;
#[cfg(feature = "editor")]
mod editor;

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::new());
}

/// Runs `f` on the state after checking that a call has memory for its small allocations.
fn with<R>(f: impl FnOnce(&mut State) -> Result<R, Code>) -> Result<R, Code> {
    with_any_memory(|state| {
        room(SMALL)?;
        f(state)
    })
}

/// Runs `f`, which allocates nothing or checks it itself, on the state. A call that crashed,
/// for example because the stack was full, never gave the state back, so the borrow is still
/// open and every later call returns [`Code::Crashed`].
fn with_any_memory<R>(f: impl FnOnce(&mut State) -> Result<R, Code>) -> Result<R, Code> {
    STATE.with(|state| match state.try_borrow_mut() {
        Ok(mut state) => f(&mut state),
        Err(_) => Err(Code::Crashed),
    })
}

fn code(result: Result<i32, Code>) -> i32 {
    result.unwrap_or_else(|code| code as i32)
}

/// Makes the byte input `len` bytes long and returns its address, or 0 without memory.
#[unsafe(no_mangle)]
pub extern "C" fn octo_input(len: u32) -> u32 {
    with_any_memory(|state| state.input(len)).unwrap_or(0)
}

/// Makes the word input `len` `u32` words long and returns its address, or 0 without memory.
#[unsafe(no_mangle)]
pub extern "C" fn octo_words(len: u32) -> u32 {
    with_any_memory(|state| state.words(len)).unwrap_or(0)
}

/// Returns the address of the output, which holds the result of the last call that wrote one.
#[unsafe(no_mangle)]
pub extern "C" fn octo_output() -> u32 {
    with_any_memory(|state| Ok(state.output())).unwrap_or(0)
}

/// Returns the length of the output.
#[unsafe(no_mangle)]
pub extern "C" fn octo_output_len() -> i32 {
    code(with_any_memory(|state| state.output_len()))
}

/// Returns the address of the word output, which holds the result of the last call that wrote
/// words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_word_output() -> u32 {
    with_any_memory(|state| Ok(state.word_output())).unwrap_or(0)
}
