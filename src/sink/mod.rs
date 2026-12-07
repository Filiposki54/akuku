/// Idle colour (`0x10_12_18`) in BT.601 studio-range YUYV422 (`[Y0, U, Y1, V]`).
#[cfg_attr(
    not(any(target_os = "linux", windows, test)),
    allow(dead_code, reason = "no YUYV sink on this platform")
)]
pub const IDLE_YUYV: [u8; 4] = [32, 131, 32, 127];

/// Fills a YUYV422 buffer with a repeating `[Y0, U, Y1, V]` macropixel.
pub fn fill_yuyv(buf: &mut [u8], macropixel: [u8; 4]) {
    for chunk in buf.as_chunks_mut::<4>().0 {
        *chunk = macropixel;
    }
}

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
