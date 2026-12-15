//! timesink-core: everything about *what* gets recorded, with no Hyprland or UI code.
//!
//! Data flows through the modules in this order:
//!   raw Hyprland window  ->  `sanitize` (privacy rules, uses `title`)
//!                        ->  `model::WindowSnapshot`
//!                        ->  `tracker` (turns snapshots into time intervals)
//!                        ->  `db` (stores the intervals in SQLite)

pub mod appmap;
pub mod config;
pub mod data;
pub mod db;
pub mod demo;
pub mod devices;
pub mod domains;
pub mod listen;
pub mod model;
pub mod paths;
pub mod period;
pub mod presence;
pub mod sanitize;
pub mod settings;
pub mod stats;
pub mod syncdoc;
pub mod theme;
pub mod title;
pub mod tracker;
