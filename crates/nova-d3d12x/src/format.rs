//! Console formats the PC names or uses differently (VIctory's victory-gpu resource.rs `pc_format`, `target_format`).

/// The console numbers its depth formats D32_FLOAT_S8X24 (and its typeless and view forms) 118-120; the PC 45-47.
pub fn pc_format(format: u32) -> u32 {
    match format {
        118 => 45,
        119 => 46,
        120 => 47,
        other => other,
    }
}

/// A format the host GPU renders to or writes as unordered access, for the title's: the console renders to
/// B5G5R5A1 (86) and B4G4R4A4 (115), which NVIDIA refuses, and to R9G9B9E5 (67), which no PC GPU does: RGBA8 (the same
/// channels, every 4-bit level exact, every 5-bit one within 1/510) and RGBA16F stand in.
pub fn target_format(format: u32) -> u32 {
    match pc_format(format) {
        86 | 115 => 28,
        67 => 10,
        other => other,
    }
}

/// The linear format of an sRGB one (D3D12 has no unordered access in sRGB; VIctory's `fits`).
pub fn linear(format: u32) -> u32 {
    match format {
        29 => 28,
        91 => 87,
        93 => 88,
        72 => 71,
        75 => 74,
        78 => 77,
        99 => 98,
        other => other,
    }
}

/// The typeless format of a colour format's family (for textures viewed in more than one of its formats).
pub fn typeless_of(format: u32) -> Option<u32> {
    match format {
        28 | 29 | 30 | 31 | 32 => Some(27),
        87 | 91 => Some(90),
        88 | 93 => Some(92),
        _ => None,
    }
}

/// The typed format a view of a typeless texture takes when the title's view names none: the family's UNORM.
pub fn typed_of(typeless: u32) -> u32 {
    match typeless {
        27 => 28,
        90 => 87,
        92 => 88,
        other => other,
    }
}

/// The depth format a depth-stencil view takes of a texture in a depth format's family (D3D12 makes no depth view
/// in a typeless or colour format: R32G8X24 typeless (19) and its plane views 21/22 view as D32_FLOAT_S8X24 (20),
/// R32 typeless 39 and R32_FLOAT 41 as D32_FLOAT 40, R24G8 typeless 44 and 46/47 as D24_UNORM_S8 45, R16 typeless 53
/// and R16_UNORM 56 as D16_UNORM 55). The depth formats themselves are kept.
pub fn depth_of(format: u32) -> u32 {
    match format {
        19 | 21 | 22 => 20,
        39 | 41 => 40,
        44 | 46 | 47 => 45,
        53 | 56 => 55,
        other => other,
    }
}

/// Integer formats: D3D12 cannot blend into them (the console ignores blending there; titles leave it on).
pub fn integer(format: u32) -> bool {
    // DXGI: the _UINT and _SINT formats.
    matches!(format, 3 | 4 | 7 | 8 | 12 | 14 | 17 | 18 | 25 | 30 | 32 | 36 | 38 | 42 | 43 | 50 | 52 | 57 | 59 | 62 | 64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn depth_views_name_a_depth_format() {
        assert_eq!(super::depth_of(19), 20);
        assert_eq!(super::depth_of(39), 40);
        assert_eq!(super::depth_of(44), 45);
        assert_eq!(super::depth_of(53), 55);
        assert_eq!(super::depth_of(20), 20);
        assert_eq!(super::depth_of(28), 28);
    }

    use super::*;
    #[test]
    fn stand_ins() {
        assert_eq!(target_format(115), 28);
        assert_eq!(target_format(118), 45);
        assert_eq!(pc_format(28), 28);
        assert!(integer(62) && integer(30) && !integer(63) && !integer(28) && !integer(31));
    }
}
