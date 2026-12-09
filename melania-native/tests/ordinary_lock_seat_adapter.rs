//! Standalone compile/test entry for the present-only adapter. No product module wiring.
#![allow(dead_code)]
#[path = "../src/ordinary_lock_seat_adapter.rs"]
mod ordinary_lock_seat_adapter;
#[path = "../src/seat_drm_lease.rs"]
mod seat_drm_lease;
#[path = "../src/ordinary_lock_lifecycle.rs"]
mod ordinary_lock_lifecycle;
#[path = "../src/ordinary_lock_prompt.rs"]
mod ordinary_lock_prompt;
