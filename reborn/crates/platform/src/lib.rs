//! Native Windows input/audio backends.
//!
//! These are deliberately outside `victory-reborn-runtime`: the runtime crate
//! forbids unsafe code, while XInput and winmm are FFI. Handles are owned here
//! and are never passed into the renderer or guest memory.

#![deny(unused_must_use)]

#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod controller;

#[cfg(windows)]
pub use audio::WaveOutAudioSink;
#[cfg(windows)]
pub use controller::XInputController;

/// Probe whether the platform backend can open a device, without opening one.
#[cfg(windows)]
pub fn audio_device_count() -> u32 {
    // SAFETY: winmm query takes no pointers and has no lifetime.
    unsafe { windows_sys::Win32::Media::Audio::waveOutGetNumDevs() }
}

#[cfg(not(windows))]
pub fn audio_device_count() -> u32 {
    0
}
