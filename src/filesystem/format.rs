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
    fn modified_has_fixed_shape() {
        let text = modified(SystemTime::UNIX_EPOCH);
        // Local time zone varies; check the shape only.
        assert_eq!(text.len(), 16, "{text}");
        assert_eq!(&text[4..5], "-");
        assert_eq!(&text[10..11], " ");
        assert_eq!(&text[13..14], ":");
    }
}
