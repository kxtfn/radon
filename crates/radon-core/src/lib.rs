//! Ядро Radon: сбор данных о системе без зависимостей от интерфейса.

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
