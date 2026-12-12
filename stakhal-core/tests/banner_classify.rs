use stakhal_core::adapter::{classify_banner, classify_banner_with_prefixes, BannerKind};

#[test]
fn classify_banner_core_cases() {
    assert_eq!(
        classify_banner("AA_BUILD: v1.2.0\r\n"),
        BannerKind::Release("v1.2.0".to_string())
    );
    assert_eq!(
        classify_banner("STAKHAL_BUILD: v1.2.0"),
        BannerKind::Release("v1.2.0".to_string())
    );

    assert_eq!(
        classify_banner("AA_BUILD: v1.2.0-3-gabc12345\r\n"),
        BannerKind::Dev("v1.2.0-3-gabc12345".to_string())
    );
    assert_eq!(
        classify_banner("STAKHAL_BUILD: abc12345 branch=feat/uart5-pi-comm\r\n"),
        BannerKind::Dev("abc12345".to_string())
    );

    assert_eq!(classify_banner("AA_BUILD: v1.2.0-dirty"), BannerKind::Dirty);
    assert_eq!(
        classify_banner("STAKHAL_BUILD: abc12345-dirty\r\n"),
        BannerKind::Dirty
    );

    assert_eq!(classify_banner("garbage"), BannerKind::Unknown);
    assert_eq!(classify_banner("AA_BUILD: garbage"), BannerKind::Unknown);
    assert_eq!(classify_banner("AA_BUILD: v1.2.0-rc1"), BannerKind::Unknown);
    assert_eq!(classify_banner("STAKHAL_BUILD:   "), BannerKind::Unknown);
}

#[test]
fn classify_banner_custom_prefix_and_prefixed_log_line() {
    assert_eq!(
        classify_banner("[BOOT] STAKHAL_BUILD: v2.0.10\r\n"),
        BannerKind::Release("v2.0.10".to_string())
    );
    assert_eq!(
        classify_banner_with_prefixes("CUSTOM_FW: v0.1.0-12-g0123abcd", &["CUSTOM_FW:"]),
        BannerKind::Dev("v0.1.0-12-g0123abcd".to_string())
    );
}
