//! Integration tests for `cation-core`.
//!
//! One binary, so every test runs in one process and they all run at the same
//! time: each brings the server and the [client pools][clients] it needs.
//!
//! [clients]: cation_core::net::client::Clients

mod api;
mod chunked;
mod common;
mod java_runtime;
mod java_zulu;
mod range;
mod real_instances;
mod vanilla_game;
