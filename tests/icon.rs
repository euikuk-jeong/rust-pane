//! The app icon files that are built into the app and its packages.

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon/");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}{name}")).unwrap()
}

#[test]
fn window_icon_decodes_at_256() {
    let icon = eframe::icon_data::from_png_bytes(&read("icon-256.png")).unwrap();
    assert_eq!((icon.width, icon.height), (256, 256));
}

#[test]
fn ico_has_small_and_large_sizes() {
    let d = read("rust-pane.ico");
    assert_eq!(&d[..4], &[0, 0, 1, 0]);
    let n = u16::from_le_bytes([d[4], d[5]]) as usize;
    let sizes: Vec<u32> = (0..n)
        .map(|i| match d[6 + 16 * i] {
            0 => 256,
            s => s as u32,
        })
        .collect();
    for s in [16, 32, 48, 256] {
        assert!(sizes.contains(&s), "{s} missing in {sizes:?}");
    }
}

#[test]
fn icns_length_matches_and_has_1024() {
    let d = read("rust-pane.icns");
    assert_eq!(&d[..4], b"icns");
    assert_eq!(
        u32::from_be_bytes(d[4..8].try_into().unwrap()) as usize,
        d.len()
    );
    let mut types = Vec::new();
    let mut i = 8;
    while i < d.len() {
        types.push(d[i..i + 4].to_vec());
        i += u32::from_be_bytes(d[i + 4..i + 8].try_into().unwrap()) as usize;
    }
    assert_eq!(i, d.len());
    assert!(types.contains(&b"ic10".to_vec()));
    assert!(types.contains(&b"icp4".to_vec()));
}
