//! Glue between the Kotlin app and the core. Empty on other platforms so the
//! workspace still builds there.
#[cfg(target_os = "android")]
mod audio;
#[cfg(target_os = "android")]
mod bridge;
