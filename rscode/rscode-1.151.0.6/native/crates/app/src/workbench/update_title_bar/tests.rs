use std::time::Duration;

use super::*;

fn update() -> Update {
    Update { version: "bbbbbbbbbb".into(), product_version: "1.148.0".into(), timestamp: 0, url: "https://example.com/a.zip".into(), sha256hash: "ab".repeat(32) }
}

#[test]
fn download_progress_is_formatted_as_upstream() {
    assert_eq!(progress_percent(1, Some(3)), Some(33));
    assert_eq!(progress_percent(1, Some(0)), None);
    assert_eq!(format_bytes(512.), "512 B");
    assert_eq!(format_bytes(1536.), "1.5 KB");
    assert_eq!(format_bytes(10. * 1024. * 1024.), "10 MB");
    assert_eq!(format_time_remaining(45), "45s");
    assert_eq!(format_time_remaining(150), "2 min");
    assert_eq!(format_time_remaining(3600), "1 hour");
    assert_eq!(format_time_remaining(5400), "1.5 hours");
    assert_eq!(time_remaining(50, 100, Duration::from_secs(10)), Some(10));
    assert_eq!(download_speed(0, Duration::from_secs(1)), None);
}

/// updateTooltip.css `.product-details`: a version too long for the line wraps beside the logo, its copy button still
/// inside the tooltip.
#[gpui::test]
fn a_long_version_row_wraps_inside_the_tooltip(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    let update = Update { version: "f681223abcdef0123456789".into(), product_version: "1.148.0.2-insider".into(), ..update() };
    workbench.update(cx, |workbench, cx| {
        workbench.update_state = State::AvailableForDownload { update };
        workbench.update_title_bar.context = true;
        cx.notify();
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.show_update_tooltip(false, window, cx));
    cx.run_until_parked();
    let tooltip = cx.debug_bounds("update-tooltip").expect("the tooltip shows");
    let copy = cx.debug_bounds("latest-version").expect("the tooltip shows the latest version");
    assert!(copy.right() <= tooltip.right() - px(PADDING), "the copy button ends at {:?}, past the tooltip's content edge {:?}", copy.right(), tooltip.right() - px(PADDING));
}

#[test]
fn localized_update_version_keeps_the_copy_value_and_progress_units() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/workbench/contrib/update/browser/updateTooltip": { "updateTooltip.latestVersionLabelWithCommit": "{1} — najnowsza wersja {0}" },
        "vs/workbench/contrib/update/common/updateUtils": { "update.timeRemainingHours": "{0} godz." }
    }));
    assert_eq!(version_label(false, "1.2.3", "123456789"), ("1234567 — najnowsza wersja 1.2.3".into(), "1.2.3 (123456789)".into()));
    assert_eq!(format_time_remaining(5400), "1.5 godz.");
    assert_eq!(format_time_remaining(3600), "1 hour");
}
