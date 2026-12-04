// SPDX-License-Identifier: AGPL-3.0-only
//! Guest side of the Wasm ABI, used only by [`crate::export_script!`].
//!
//! Pointers and lengths cross the boundary as `u32` (Wasm `i32`); a reply is
//! one `u64` (Wasm `i64`) holding the pointer in the high and the length in
//! the low 32 bits. The reply buffer stays alive until the next call, and
//! the host discards the whole instance after one job.

use crate::runtime::{self, Entrypoint};
use std::cell::RefCell;
use std::sync::Once;

thread_local! {
    /// The most recent reply, kept alive for the host to read.
    static REPLY: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// Message of the most recent panic, read by the host after a trap.
    static PANIC: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Installs the panic hook once per instance.
static HOOK: Once = Once::new();

/// Returns `pointer` and `length` packed into one `u64`.
fn pack(pointer: u32, length: u32) -> u64 {
    (u64::from(pointer) << 32) | u64::from(length)
}

/// Keeps `bytes` as the current reply and returns its packed location.
fn publish(bytes: Vec<u8>) -> u64 {
    REPLY.with(|reply| {
        let mut reply = reply.borrow_mut();
        *reply = bytes;
        pack(reply.as_ptr() as usize as u32, reply.len() as u32)
    })
}

/// Records panic messages so the host can report them after the trap.
fn install_panic_hook() {
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let message = info.to_string();
            PANIC.with(|panic| {
                if let Ok(mut panic) = panic.try_borrow_mut() {
                    *panic = message;
                }
            });
        }));
    });
}

/// Returns a buffer of exactly `length` bytes for the host to write a job
/// into; ownership passes to [`run`].
pub fn alloc(length: u32) -> u32 {
    let mut buffer = Vec::<u8>::with_capacity(length as usize);
    let pointer = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    pointer as usize as u32
}

/// Returns the packed location of the JSON manifest of `E`.
pub fn describe<E: Entrypoint>() -> u64 {
    install_panic_hook();
    publish(runtime::describe_json::<E>())
}

/// Runs the JSON job of `length` bytes at `pointer` through `E` and returns
/// the packed location of the JSON reply.
pub fn run<E: Entrypoint>(pointer: u32, length: u32) -> u64 {
    install_panic_hook();
    // SAFETY: the host obtained `pointer` from `alloc(length)`, which leaked
    // a `Vec<u8>` of exactly `length` capacity, wrote `length` bytes into it
    // and hands it over once; this call takes back ownership and frees it.
    let input = unsafe {
        Vec::from_raw_parts(
            pointer as usize as *mut u8,
            length as usize,
            length as usize,
        )
    };
    let reply = runtime::run_json::<E>(&input);
    drop(input);
    publish(reply)
}

/// Returns the packed location of the last panic message; empty when the
/// guest has not panicked.
pub fn panic_message() -> u64 {
    let message = PANIC.with(|panic| panic.borrow().clone());
    publish(message.into_bytes())
}
