//! The cases of extensionValidator.test.ts.

use super::*;

/// `isValidVersion` cases: product version, `engines.vscode`, expected.
const IS_VALID_VERSION: &[(&str, &str, bool)] = &[
    ("0.10.0-dev", "x.x.x", true),
    ("0.10.0-dev", "0.x.x", true),
    ("0.10.0-dev", "0.10.0", true),
    ("0.10.0-dev", "0.10.2", false),
    ("0.10.0-dev", "^0.10.2", false),
    ("0.10.0-dev", "0.10.x", true),
    ("0.10.0-dev", "^0.10.0", true),
    ("0.10.0-dev", "*", true),
    ("0.10.0-dev", ">=0.0.1", true),
    ("0.10.0-dev", ">=0.0.10", true),
    ("0.10.0-dev", ">=0.10.0", true),
    ("0.10.0-dev", ">=0.10.1", false),
    ("0.10.0-dev", ">=1.0.0", false),
    ("0.10.0", "x.x.x", true),
    ("0.10.0", "0.x.x", true),
    ("0.10.0", "0.10.0", true),
    ("0.10.0", "0.10.2", false),
    ("0.10.0", "^0.10.2", false),
    ("0.10.0", "0.10.x", true),
    ("0.10.0", "^0.10.0", true),
    ("0.10.0", "*", true),
    ("0.10.1", "x.x.x", true),
    ("0.10.1", "0.x.x", true),
    ("0.10.1", "0.10.0", false),
    ("0.10.1", "0.10.2", false),
    ("0.10.1", "^0.10.2", false),
    ("0.10.1", "0.10.x", true),
    ("0.10.1", "^0.10.0", true),
    ("0.10.1", "*", true),
    ("0.10.100", "x.x.x", true),
    ("0.10.100", "0.x.x", true),
    ("0.10.100", "0.10.0", false),
    ("0.10.100", "0.10.2", false),
    ("0.10.100", "^0.10.2", true),
    ("0.10.100", "0.10.x", true),
    ("0.10.100", "^0.10.0", true),
    ("0.10.100", "*", true),
    ("0.11.0", "x.x.x", true),
    ("0.11.0", "0.x.x", true),
    ("0.11.0", "0.10.0", false),
    ("0.11.0", "0.10.2", false),
    ("0.11.0", "^0.10.2", false),
    ("0.11.0", "0.10.x", false),
    ("0.11.0", "^0.10.0", false),
    ("0.11.0", "*", true),
    ("1.0.0", "x.x.x", true),
    ("1.0.0", "0.x.x", true),
    ("1.0.0", "0.10.0", false),
    ("1.0.0", "0.10.2", false),
    ("1.0.0", "^0.10.2", true),
    ("1.0.0", "0.10.x", true),
    ("1.0.0", "^0.10.0", true),
    ("1.0.0", "1.0.0", true),
    ("1.0.0", "^1.0.0", true),
    ("1.0.0", "^2.0.0", false),
    ("1.0.0", "*", true),
    ("1.0.0", ">=0.0.1", true),
    ("1.0.0", ">=0.0.10", true),
    ("1.0.0", ">=0.10.0", true),
    ("1.0.0", ">=0.10.1", true),
    ("1.0.0", ">=1.0.0", true),
    ("1.0.0", ">=1.1.0", false),
    ("1.0.0", ">=1.0.1", false),
    ("1.0.0", ">=2.0.0", false),
    ("1.0.100", "x.x.x", true),
    ("1.0.100", "0.x.x", true),
    ("1.0.100", "0.10.0", false),
    ("1.0.100", "0.10.2", false),
    ("1.0.100", "^0.10.2", true),
    ("1.0.100", "0.10.x", true),
    ("1.0.100", "^0.10.0", true),
    ("1.0.100", "1.0.0", false),
    ("1.0.100", "^1.0.0", true),
    ("1.0.100", "^1.0.1", true),
    ("1.0.100", "^2.0.0", false),
    ("1.0.100", "*", true),
    ("1.100.0", "x.x.x", true),
    ("1.100.0", "0.x.x", true),
    ("1.100.0", "0.10.0", false),
    ("1.100.0", "0.10.2", false),
    ("1.100.0", "^0.10.2", true),
    ("1.100.0", "0.10.x", true),
    ("1.100.0", "^0.10.0", true),
    ("1.100.0", "1.0.0", false),
    ("1.100.0", "^1.0.0", true),
    ("1.100.0", "^1.1.0", true),
    ("1.100.0", "^1.100.0", true),
    ("1.100.0", "^2.0.0", false),
    ("1.100.0", "*", true),
    ("1.100.0", ">=1.99.0", true),
    ("1.100.0", ">=1.100.0", true),
    ("1.100.0", ">=1.101.0", false),
    ("2.0.0", "x.x.x", true),
    ("2.0.0", "0.x.x", false),
    ("2.0.0", "0.10.0", false),
    ("2.0.0", "0.10.2", false),
    ("2.0.0", "^0.10.2", false),
    ("2.0.0", "0.10.x", false),
    ("2.0.0", "^0.10.0", false),
    ("2.0.0", "1.0.0", false),
    ("2.0.0", "^1.0.0", false),
    ("2.0.0", "^1.1.0", false),
    ("2.0.0", "^1.100.0", false),
    ("2.0.0", "^2.0.0", true),
    ("2.0.0", "*", true),
];

/// `isValidExtensionVersion` cases: product version, `engines.vscode`, builtin, has main, expected.
const IS_VALID_EXTENSION_VERSION: &[(&str, &str, bool, bool, bool)] = &[
    ("0.10.0-dev", "*", false, true, false),
    ("0.10.0-dev", "x.x.x", false, true, false),
    ("0.10.0-dev", "0.x.x", false, true, false),
    ("0.10.0-dev", "*", true, true, true),
    ("0.10.0-dev", "x.x.x", true, true, true),
    ("0.10.0-dev", "0.x.x", true, true, true),
    ("0.10.0-dev", "0.10.x", true, true, true),
    ("1.10.0-dev", "1.x.x", true, true, true),
    ("1.10.0-dev", "1.10.x", true, true, true),
    ("0.10.0-dev", "*", true, false, true),
    ("0.10.0-dev", "x.x.x", true, false, true),
    ("0.10.0-dev", "0.x.x", true, false, true),
    ("0.10.0-dev", "0.10.x", true, false, true),
    ("1.10.0-dev", "1.x.x", true, false, true),
    ("1.10.0-dev", "1.10.x", true, false, true),
    ("0.10.0-dev", "0.10.x", false, true, true),
    ("1.10.0-dev", "1.x.x", false, true, true),
    ("1.10.0-dev", "1.10.x", false, true, true),
    ("0.10.0-dev", "*", false, false, true),
    ("0.10.0-dev", "x.x.x", false, false, true),
    ("0.10.0-dev", "0.x.x", false, false, true),
    ("0.10.0-dev", "0.10.x", false, false, true),
    ("1.10.0-dev", "1.x.x", false, false, true),
    ("1.10.0-dev", "1.10.x", false, false, true),
    ("0.10.0-dev", ">=0.9.1-pre.1", false, false, true),
    ("0.10.0-dev", "*", false, false, true),
    ("0.10.0-dev", "x.x.x", false, false, true),
    ("0.10.0-dev", "0.x.x", false, false, true),
    ("0.10.0-dev", "0.10.x", false, false, true),
    ("1.10.0-dev", "1.x.x", false, false, true),
    ("1.10.0-dev", "1.10.x", false, false, true),
    ("0.10.0-dev", "*", false, false, true),
    ("0.10.0-dev", "x.x.x", false, false, true),
    ("0.10.0-dev", "0.x.x", false, false, true),
    ("0.10.0-dev", "0.10.x", false, false, true),
    ("1.10.0-dev", "1.x.x", false, false, true),
    ("1.10.0-dev", "1.10.x", false, false, true),
    ("0.10.0-dev", "x.x.x", false, true, false),
    ("0.10.0-dev", "0.x.x", false, true, false),
    ("0.10.0-dev", "0.10.0", false, true, true),
    ("0.10.0-dev", "0.10.2", false, true, false),
    ("0.10.0-dev", "^0.10.2", false, true, false),
    ("0.10.0-dev", "0.10.x", false, true, true),
    ("0.10.0-dev", "^0.10.0", false, true, true),
    ("0.10.0-dev", "*", false, true, false),
    ("0.10.0", "x.x.x", false, true, false),
    ("0.10.0", "0.x.x", false, true, false),
    ("0.10.0", "0.10.0", false, true, true),
    ("0.10.0", "0.10.2", false, true, false),
    ("0.10.0", "^0.10.2", false, true, false),
    ("0.10.0", "0.10.x", false, true, true),
    ("0.10.0", "^0.10.0", false, true, true),
    ("0.10.0", "*", false, true, false),
    ("0.10.1", "x.x.x", false, true, false),
    ("0.10.1", "0.x.x", false, true, false),
    ("0.10.1", "0.10.0", false, true, false),
    ("0.10.1", "0.10.2", false, true, false),
    ("0.10.1", "^0.10.2", false, true, false),
    ("0.10.1", "0.10.x", false, true, true),
    ("0.10.1", "^0.10.0", false, true, true),
    ("0.10.1", "*", false, true, false),
    ("0.10.100", "x.x.x", false, true, false),
    ("0.10.100", "0.x.x", false, true, false),
    ("0.10.100", "0.10.0", false, true, false),
    ("0.10.100", "0.10.2", false, true, false),
    ("0.10.100", "^0.10.2", false, true, true),
    ("0.10.100", "0.10.x", false, true, true),
    ("0.10.100", "^0.10.0", false, true, true),
    ("0.10.100", "*", false, true, false),
    ("0.11.0", "x.x.x", false, true, false),
    ("0.11.0", "0.x.x", false, true, false),
    ("0.11.0", "0.10.0", false, true, false),
    ("0.11.0", "0.10.2", false, true, false),
    ("0.11.0", "^0.10.2", false, true, false),
    ("0.11.0", "0.10.x", false, true, false),
    ("0.11.0", "^0.10.0", false, true, false),
    ("0.11.0", "*", false, true, false),
    ("1.0.0", "x.x.x", false, true, false),
    ("1.0.0", "0.x.x", false, true, false),
    ("1.0.0", "0.10.0", false, true, false),
    ("1.0.0", "0.10.2", false, true, false),
    ("1.0.0", "^0.10.2", false, true, true),
    ("1.0.0", "0.10.x", false, true, true),
    ("1.0.0", "^0.10.0", false, true, true),
    ("1.0.0", "*", false, true, false),
    ("1.10.0", "x.x.x", false, true, false),
    ("1.10.0", "1.x.x", false, true, true),
    ("1.10.0", "1.10.0", false, true, true),
    ("1.10.0", "1.10.2", false, true, false),
    ("1.10.0", "^1.10.2", false, true, false),
    ("1.10.0", "1.10.x", false, true, true),
    ("1.10.0", "^1.10.0", false, true, true),
    ("1.10.0", "*", false, true, false),
    ("1.0.0", "x.x.x", false, true, false),
    ("1.0.0", "0.x.x", false, true, false),
    ("1.0.0", "0.10.0", false, true, false),
    ("1.0.0", "0.10.2", false, true, false),
    ("1.0.0", "^0.10.2", false, true, true),
    ("1.0.0", "0.10.x", false, true, true),
    ("1.0.0", "^0.10.0", false, true, true),
    ("1.0.0", "1.0.0", false, true, true),
    ("1.0.0", "^1.0.0", false, true, true),
    ("1.0.0", "^2.0.0", false, true, false),
    ("1.0.0", "*", false, true, false),
    ("1.0.100", "x.x.x", false, true, false),
    ("1.0.100", "0.x.x", false, true, false),
    ("1.0.100", "0.10.0", false, true, false),
    ("1.0.100", "0.10.2", false, true, false),
    ("1.0.100", "^0.10.2", false, true, true),
    ("1.0.100", "0.10.x", false, true, true),
    ("1.0.100", "^0.10.0", false, true, true),
    ("1.0.100", "1.0.0", false, true, false),
    ("1.0.100", "^1.0.0", false, true, true),
    ("1.0.100", "^1.0.1", false, true, true),
    ("1.0.100", "^2.0.0", false, true, false),
    ("1.0.100", "*", false, true, false),
    ("1.100.0", "x.x.x", false, true, false),
    ("1.100.0", "0.x.x", false, true, false),
    ("1.100.0", "0.10.0", false, true, false),
    ("1.100.0", "0.10.2", false, true, false),
    ("1.100.0", "^0.10.2", false, true, true),
    ("1.100.0", "0.10.x", false, true, true),
    ("1.100.0", "^0.10.0", false, true, true),
    ("1.100.0", "1.0.0", false, true, false),
    ("1.100.0", "^1.0.0", false, true, true),
    ("1.100.0", "^1.1.0", false, true, true),
    ("1.100.0", "^1.100.0", false, true, true),
    ("1.100.0", "^2.0.0", false, true, false),
    ("1.100.0", "*", false, true, false),
    ("2.0.0", "x.x.x", false, true, false),
    ("2.0.0", "0.x.x", false, true, false),
    ("2.0.0", "0.10.0", false, true, false),
    ("2.0.0", "0.10.2", false, true, false),
    ("2.0.0", "^0.10.2", false, true, false),
    ("2.0.0", "0.10.x", false, true, false),
    ("2.0.0", "^0.10.0", false, true, false),
    ("2.0.0", "1.0.0", false, true, false),
    ("2.0.0", "^1.0.0", false, true, false),
    ("2.0.0", "^1.1.0", false, true, false),
    ("2.0.0", "^1.100.0", false, true, false),
    ("2.0.0", "^2.0.0", false, true, true),
    ("2.0.0", "*", false, true, false),
    ("1.10.0", "^1.10.0-20210511", false, true, true),
    ("1.10.0", "^1.10.0-20210510", false, true, true),
    ("1.10.0", "^1.10.0-20210512", false, true, false),
    ("1.10.1", "^1.10.0-20200101", false, true, true),
    ("1.11.0", "^1.10.0-20200101", false, true, true),
    ("1.10.0", "^1.10.0-202105111400", false, true, true),
    ("1.10.0", "^1.10.0-202105112359", false, true, false),
    ("1.10.0", "^1.10.0-202105110000", false, true, true),
];

/// `productVersion` of the upstream test, which is the product date: 2021-05-11T21:54:30.577Z.
const PRODUCT_DATE: Option<i64> = Some(1_620_770_070_577);

#[test]
fn is_valid_version_cases() {
    for (version, desired, expected) in IS_VALID_VERSION {
        assert_eq!(is_valid_version(version, PRODUCT_DATE, desired), *expected, "{version} against {desired}");
    }
}

#[test]
fn is_valid_extension_version_cases() {
    for (version, desired, is_builtin, has_main, expected) in IS_VALID_EXTENSION_VERSION {
        let mut manifest = serde_json::json!({ "name": "test", "publisher": "test", "version": "0.0.0", "engines": { "vscode": desired } });
        if *has_main {
            manifest["main"] = "something".into();
        }
        let result = is_valid_extension_version(version, PRODUCT_DATE, &manifest, *is_builtin);
        assert_eq!(result.is_ok(), *expected, "{version} against {desired}, builtin {is_builtin}, main {has_main}: {result:?}");
    }
}

#[test]
fn checks_browser_only_extensions() {
    let manifest = serde_json::json!({ "name": "test", "publisher": "test", "version": "0.0.0", "engines": { "vscode": "^1.45.0" }, "browser": "something" });
    assert!(is_valid_extension_version("1.44.0", None, &manifest, false).is_err());
}

#[test]
fn insider_engines_follow_the_version_not_the_quality() {
    // As extensionValidator.ts: `-insider` is no NOT_BEFORE date, so only the version numbers decide, on either quality.
    let manifest = |engine: &str| serde_json::json!({ "name": "test", "publisher": "test", "version": "0.0.0", "engines": { "vscode": engine }, "main": "something" });
    for engine in ["^1.149.0-insider", "^1.149.0", "^1.101.0-insider", ">=1.149.0", "1.x.x"] {
        assert!(is_valid_extension_version("1.149.0-insider", PRODUCT_DATE, &manifest(engine), false).is_ok(), "{engine}");
    }
    assert!(is_valid_extension_version("1.149.0-insider", PRODUCT_DATE, &manifest("^1.150.0-insider"), false).is_err());
    assert!(is_valid_extension_version("1.148.0", PRODUCT_DATE, &manifest("^1.149.0-insider"), false).is_err());
    assert!(is_valid_extension_version("1.149.0", PRODUCT_DATE, &manifest("^1.149.0-insider"), false).is_ok());
}

#[test]
fn parses_and_normalizes() {
    let parsed = parse_version("^1.10.2").unwrap();
    assert_eq!((parsed.has_caret, parsed.major_base, parsed.minor_base, parsed.patch_base), (true, 1, 10, 2));
    assert_eq!(parse_version("0.10"), None);
    assert_eq!(parse_version("0.x.x.x"), None);
    let normalized = normalize_version(parse_version("^1.10.0-20210511").unwrap());
    assert_eq!((normalized.minor_must_equal, normalized.not_before), (false, 1_620_691_200_000));
}

#[test]
fn rejects_an_unspecific_engine() {
    let manifest = serde_json::json!({ "name": "a", "publisher": "p", "version": "1.0.0", "engines": { "vscode": "x.x.x" }, "main": "./out" });
    let error = validate_extension_manifest("1.147.0", None, &manifest, false).unwrap_err();
    assert_eq!(error, "Version specified in `engines.vscode` (x.x.x) is not specific enough. For vscode versions before 1.0.0, please define at a minimum the major and minor desired version. E.g. ^0.10.0, 0.10.x, 0.11.0, etc.");
    let manifest = serde_json::json!({ "name": "a", "publisher": "p", "version": "1.0.0", "engines": { "vscode": "^1.200.0" }, "main": "./out" });
    let error = validate_extension_manifest("1.147.0", None, &manifest, false).unwrap_err();
    assert_eq!(error, "Extension is not compatible with KnoxCoder 1.147.0. Extension requires: ^1.200.0.");
}
