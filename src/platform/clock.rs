use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub fn qpc() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v).ok() };
    v
}

pub fn freq() -> i64 {
    use std::sync::OnceLock;
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut v = 1;
        unsafe { QueryPerformanceFrequency(&mut v).ok() };
        v
    })
}

/// Performance-counter ticks to milliseconds.
pub fn ms(ticks: i64) -> f64 {
    ticks as f64 * 1000.0 / freq() as f64
}

pub fn now_ms() -> f64 {
    ms(qpc())
}
