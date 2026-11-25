#[cfg(target_os = "linux")]
mod v4l2;
#[cfg(target_os = "linux")]
pub use v4l2::Sink;

#[cfg(not(target_os = "linux"))]
mod none;
#[cfg(not(target_os = "linux"))]
pub use none::Sink;
