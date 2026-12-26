#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
#[path = "../../scanner/src/say.rs"]
mod say;
pub mod actions;
pub mod admin;
pub mod app;
pub mod arctext;
pub mod browse;
pub mod chart;
pub mod color;
pub mod dupes;
pub mod keys;
pub mod leave;
pub mod lists;
// The same file in every app that has it, in the 2024 style.
#[rustfmt::skip]
mod named;
pub mod pagechart;
pub mod prefs;
pub mod preview;
pub mod recents;
pub mod review;
pub mod scanbar;
pub mod sunburst;
pub mod thumbs;
pub mod treemap;
pub mod treemap_view;
pub mod view;

pub const APP_NAME: &str = "Deepspace";
pub const APP_ID: &str = "io.github.prestonbrown.cosmic-ext-deepspace";
