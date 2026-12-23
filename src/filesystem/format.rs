//! Display text for sizes and dates in the file list.

use std::time::SystemTime;

/// Human-readable size. `base` is 1000 (macOS Finder) or 1024 (Windows
/// Explorer); both label units `KB`/`MB`/... as their file managers do.
/// See [`crate::platform::SIZE_UNIT_BASE`].
pub fn size(bytes: u64, base: u64) -> String {
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < base {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / base as f64;
    let mut unit = 0;
    // Switch unit before rounding could print "1000 KB" / "1024.0 KB".
    while value >= base as f64 - 0.05 && unit + 1 < UNITS.len() {
        value /= base as f64;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// Size of a disk with three digits and no space ("3.65TB", "15.3GB",
/// "952GB"), cut and not rounded, as Explorer shows drives: free space is
/// never shown larger than it is.
pub fn capacity(bytes: u64, base: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut unit = 0;
    let mut one = 1u64;
    while unit + 1 < UNITS.len() && bytes / one >= base {
        one *= base;
        unit += 1;
    }
    let whole = bytes / one;
    let decimals = match whole {
        _ if unit == 0 => 0,
        0..10 => 2,
        10..100 => 1,
        _ => 0,
    };
    let scale = 10u64.pow(decimals);
    // `u128`: the rest times 100 may not fit in `u64`.
    let rest = u128::from(bytes % one) * u128::from(scale) / u128::from(one);
    let name = UNITS[unit];
    match decimals {
        0 => format!("{whole}{name}"),
        d => format!("{whole}.{rest:0width$}{name}", width = d as usize),
    }
}

/// `YYYY-MM-DD HH:MM` in local time.
pub fn modified(time: SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = time.into();
    local.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_below_base() {
        assert_eq!(size(0, 1024), "0 B");
        assert_eq!(size(1023, 1024), "1023 B");
        assert_eq!(size(999, 1000), "999 B");
    }

    #[test]
    fn exact_units() {
        assert_eq!(size(1024, 1024), "1.0 KB");
        assert_eq!(size(1000, 1000), "1.0 KB");
        assert_eq!(size(1024 * 1024, 1024), "1.0 MB");
        assert_eq!(size(1_000_000, 1000), "1.0 MB");
    }

    #[test]
    fn decimals_below_ten_only() {
        assert_eq!(size(1536, 1024), "1.5 KB");
        assert_eq!(size(15_360, 1024), "15 KB");
        assert_eq!(size(999_400, 1000), "999 KB");
    }

    #[test]
    fn rounding_moves_to_next_unit() {
        // 999.96 KB would print as "1000 KB".
        assert_eq!(size(999_960, 1000), "1.0 MB");
        assert_eq!(size(1024 * 1024 - 1, 1024), "1.0 MB");
    }

    #[test]
    fn max_value_stays_in_largest_unit() {
        assert_eq!(size(u64::MAX, 1024), "16 EB");
        assert_eq!(size(u64::MAX, 1000), "18 EB");
    }

    #[test]
    fn capacity_has_three_digits_cut() {
        const G: u64 = 1024 * 1024 * 1024;
        assert_eq!(capacity(0, 1024), "0B");
        assert_eq!(capacity(1023, 1024), "1023B");
        assert_eq!(capacity(1024, 1024), "1.00KB");
        assert_eq!(capacity(G * 15 + G * 39 / 100, 1024), "15.3GB");
        assert_eq!(capacity(4_000_785_104_896, 1024), "3.63TB");
        assert_eq!(capacity(952 * G + G / 2, 1024), "952GB");
        assert_eq!(capacity(1023 * G, 1024), "1023GB");
        assert_eq!(capacity(494_384_795_648, 1000), "494GB");
        // 1.05: the zero after the point stays.
        assert_eq!(capacity(1_050_000_000, 1000), "1.05GB");
        assert_eq!(capacity(u64::MAX, 1024), "15.9EB");
        assert_eq!(capacity(u64::MAX, 1000), "18.4EB");
    }

    #[test]
    fn modified_has_fixed_shape() {
        let text = modified(SystemTime::UNIX_EPOCH);
        // Local time zone varies; check the shape only.
        assert_eq!(text.len(), 16, "{text}");
        assert_eq!(&text[4..5], "-");
        assert_eq!(&text[10..11], " ");
        assert_eq!(&text[13..14], ":");
    }
}
