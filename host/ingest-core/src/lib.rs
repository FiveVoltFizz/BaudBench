//! Everything between a cable and the screen, with no UI dependency.
//!
//! ```text
//! Link (serial/tcp/udp/sim/plugin) -> Deframer -> Record -> spool file
//!                                                          \-> Session -> stores, clock, findings
//! ```
//! A [`record::Record`] is the only thing a [`Session`] consumes, live or replayed,
//! so a recording always reproduces exactly what was on screen.

pub mod analyze;
pub mod can;
pub mod check;
pub mod clock;
pub mod decode;
pub mod engine;
pub mod lines;
pub mod link;
pub mod plugin;
pub mod pyramid;
pub mod record;
pub mod session;
pub mod sim;
pub mod store;

pub use bbench_protocol as protocol;
pub use engine::Engine;
pub use session::Session;

/// Nanoseconds. Session time starts at zero when the session is created.
pub type Ns = i64;
