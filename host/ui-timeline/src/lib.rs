//! Drawing and interaction for a [`bbench_ingest::Session`]. Knows nothing about
//! files, links or windows, so it can be developed against recorded fixtures.

pub mod can;
pub mod console;
pub mod gpu;
pub mod theme;
pub mod timeline;
pub mod view;

pub use theme::Theme;
pub use view::View;
