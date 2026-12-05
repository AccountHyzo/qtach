//! qtach core: everything except the front ends. Port of the Python package `src/qtach`
//! (see docs/PORTING.md); the protocol itself is documented in docs/PROTOCOL.md.

pub mod alerts;
pub mod audio;
pub mod battery;
pub mod commands;
pub mod config;
pub mod device;
pub mod eq;
pub mod hidraw;
pub mod link;
pub mod buds;
pub mod micsync;
pub mod model;
pub mod protocol;
