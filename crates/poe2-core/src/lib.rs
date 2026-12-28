//! Shared zero-GUI foundation crate for `poe2-pob-overlay`.
//!
//! Owns canonical wire-compatible DTO types, PoE 2 affix/item-text parsing,
//! crafting pool schema, configuration persistence, OS/FFI platform quarantine,
//! URL validation, price/time formatting, and ASCII text utilities.

pub mod affix;
pub mod config;
pub mod craft_pool;
pub mod fmt;
pub mod item_text;
pub mod platform;
pub mod text;
pub mod types;
pub mod url;
