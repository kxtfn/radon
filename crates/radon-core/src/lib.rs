//! Radon core: system data collection with no dependency on the UI.

#![cfg(windows)]

pub mod actions;
pub mod apps;
pub mod collector;
pub mod details;
pub mod fileinfo;
pub mod gpu;
pub mod hardware;
pub mod icons;
pub mod net;
pub mod ntproc;
pub mod procinfo;
pub mod services;
pub mod startup;
pub mod util;
