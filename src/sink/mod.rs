#[cfg(any(target_os = "linux", windows))]
mod yuyv;

#[cfg(target_os = "linux")]
mod v4l2;
#[cfg(target_os = "linux")]
pub use v4l2::Sink;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Sink;

#[cfg(not(any(target_os = "linux", windows)))]
mod none;
#[cfg(not(any(target_os = "linux", windows)))]
pub use none::Sink;
