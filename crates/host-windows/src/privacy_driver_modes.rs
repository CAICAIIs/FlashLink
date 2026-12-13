use roxmltree::Document;
use std::{collections::BTreeSet, io};

pub(super) const DEFAULT_SETTINGS: &str = include_str!("../assets/mttvdd/vdd_settings.xml");

// MttVDD 25.7.23 reports each mode in both IddCx lists. The combined limit is
// 200. The driver expands *every* global rate for each distinct size, then
// adds every explicit rate, even if it duplicates a global one (VDD #355).
const MAX_MODES: usize = 100;
type Size = (u32, u32);
const OPTIONAL: &str = "<!-- FlashLink fallback -->";

// These are optional virtual display targets, not the client's video tiers.
// The pinned XML already covers 1080p, 1440p and 4K.
const FALLBACKS: &[Size] = &[
    (1920, 1200),
    (2560, 1600),
    (2160, 1440),
    (2048, 1536),
    (2340, 1080),
    (2400, 1080),
    (2532, 1170),
    (1280, 720),
];

// Recognize the old installer's batch, never an arbitrary user's 60 Hz row.
const LEGACY_PRESETS: &[(u32, u32)] = &[
    (1280, 720),
    (1600, 900),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
    (1280, 800),
    (1600, 1000),
    (1920, 1200),
    (2560, 1600),
    (1440, 960),
    (1920, 1280),
    (2160, 1440),
    (3000, 2000),
    (2560, 1080),
    (3440, 1440),
    (1024, 768),
    (1600, 1200),
    (2048, 1536),
    // Common landscape controller sizes for matching the virtual display.
    (1560, 720),
    (2340, 1080),
    (2532, 1170),
    (3120, 1440),
    (1600, 720),
    (2400, 1080),
    (3200, 1440),
];

fn row((w, h): Size) -> String {
    format!("<resolution><width>{w}</width><height>{h}</height><refresh_rate>60</refresh_rate></resolution>")
}

fn dimensions(node: roxmltree::Node<'_, '_>) -> io::Result<Size> {
    let read = |name: &str| {
        node.children()
            .find(|n| n.has_tag_name(name))
            .and_then(|n| n.text()?.trim().parse::<u32>().ok())
            .filter(|&n| n > 0)
            .ok_or_else(|| io::Error::other("虚拟屏配置中存在无效的显示尺寸"))
    };
    Ok((read("width")?, read("height")?))
}

pub(super) fn settings_with_modes(settings: &str, modes: &[Size]) -> io::Result<String> {
    let doc = Document::parse(settings).map_err(|e| io::Error::other(e.to_string()))?;
    let resolutions = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("resolutions"))
        .ok_or_else(|| io::Error::other("虚拟屏配置缺少 resolutions 节点"))?;
    if !settings[resolutions.range()].ends_with("</resolutions>") {
        return Err(io::Error::other("虚拟屏配置缺少 resolutions 结束标记"));
    }
    let mut insert = resolutions.range().end - "</resolutions>".len();
    let global = doc
        .descendants()
        .filter(|n| n.has_tag_name("g_refresh_rate"))
        .count();
    let mut explicit = doc
        .descendants()
        .filter(|n| n.has_tag_name("refresh_rate"))
        .count();
    let mut known = BTreeSet::new();
    let mut generated = Vec::new();
    let mut optional = Vec::new();
    for node in resolutions
        .children()
        .filter(|n| n.has_tag_name("resolution"))
    {
        let size = dimensions(node)?;
        let mut range = node.range();
        if settings[range.end..].starts_with(OPTIONAL) && settings[range.clone()] == row(size) {
            range.end += OPTIONAL.len();
            optional.push(range);
        } else if LEGACY_PRESETS.contains(&size) && settings[range.clone()] == row(size) {
            generated.push((size, node.range()));
        } else {
            known.insert(size);
        }
    }

    // The previous version added all 25 sizes together. Remove only its exact
    // compact records, then re-add live screen sizes ahead of any fallbacks.
    let mut result = settings.to_owned();
    let legacy = LEGACY_PRESETS
        .iter()
        .all(|s| known.contains(s) || generated.iter().any(|(v, _)| v == s));
    if legacy {
        optional.extend(generated.into_iter().map(|(_, range)| range));
        optional.sort_by_key(|range| range.start);
    } else {
        known.extend(generated.into_iter().map(|(s, _)| s));
    }
    // Re-budget optional rows on every pass. Attaching another monitor must
    // take priority over previously installed fallbacks, even near the cap.
    for mut range in optional.into_iter().rev() {
        if settings[range.end..].starts_with("\n    ") {
            range.end += 5;
        }
        insert -= range.len();
        result.replace_range(range, "");
        explicit -= 1;
    }

    let mut total = known.len() * global + explicit;
    let mut additions = String::new();
    for (&size, required) in modes
        .iter()
        .map(|s| (s, true))
        .chain(FALLBACKS.iter().map(|s| (s, false)))
    {
        if size.0 == 0 || size.1 == 0 || known.contains(&size) {
            continue;
        }
        if total + global + 1 > MAX_MODES {
            if required {
                return Err(io::Error::other(
                    "虚拟屏模式过多，无法加入当前桌面尺寸，请减少自定义分辨率或刷新率。",
                ));
            }
            break;
        }
        total += global + 1;
        known.insert(size);
        additions.push_str(&row(size));
        if !required {
            additions.push_str(OPTIONAL);
        }
        additions.push_str("\n    ");
    }
    if total > MAX_MODES {
        return Err(io::Error::other(
            "虚拟屏模式超过 100 个，请减少自定义分辨率或刷新率。",
        ));
    }
    result.insert_str(insert, &additions);

    // Correct only the upstream typo. Leave the hash-pinned asset and custom rates intact.
    let (_, rates) = DEFAULT_SETTINGS.split_once("<global>").unwrap();
    let (stock, _) = rates.split_once("</global>").unwrap();
    let stock = format!("<global>{stock}</global>");
    Ok(result.replacen(&stock, &stock.replace(">244<", ">240<"), 1))
}

#[cfg(test)]
pub(super) fn mode_count(xml: &str) -> usize {
    let doc = Document::parse(xml).unwrap();
    let sizes: BTreeSet<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("resolution"))
        .map(|n| dimensions(n).unwrap())
        .collect();
    sizes.len()
        * doc
            .descendants()
            .filter(|n| n.has_tag_name("g_refresh_rate"))
            .count()
        + doc
            .descendants()
            .filter(|n| n.has_tag_name("refresh_rate"))
            .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_overflowing_legacy_settings_and_prioritizes_physical_desktops() {
        let mut old = DEFAULT_SETTINGS.replace(">244<", ">240<");
        for &size in LEGACY_PRESETS {
            if ![(1920, 1080), (2560, 1440), (3840, 2160)].contains(&size) {
                old.insert_str(old.find("</resolutions>").unwrap(), &(row(size) + "\n    "));
            }
        }
        assert_eq!(mode_count(&old), 189);
        let desktops = [(2560, 1600), (2160, 3840), (3440, 1440), (2880, 1800)];
        let updated = settings_with_modes(&old, &desktops).unwrap();
        assert!(mode_count(&updated) <= MAX_MODES);
        for size in desktops {
            assert_eq!(updated.matches(&row(size)).count(), 1);
        }
        assert_eq!(settings_with_modes(&updated, &desktops).unwrap(), updated);
    }

    #[test]
    fn new_monitors_displace_optional_rows_even_on_a_previous_install() {
        let first = settings_with_modes(DEFAULT_SETTINGS, &[(2880, 1800)]).unwrap();
        assert_eq!(mode_count(&first), 98);
        let screens = [(2880, 1800), (2400, 1600), (1600, 2560)];
        let next = settings_with_modes(&first, &screens).unwrap();
        assert_eq!(mode_count(&next), 98);
        for size in screens {
            assert!(next.contains(&row(size)));
        }
        assert_eq!(settings_with_modes(&next, &screens).unwrap(), next);
    }

    #[test]
    fn excessive_custom_modes_fail_without_overwriting_settings() {
        let mut xml = DEFAULT_SETTINGS.to_owned();
        for w in 2000..2010 {
            xml.insert_str(xml.find("</resolutions>").unwrap(), &row((w, 1000)));
        }
        assert_eq!(mode_count(&xml), 105);
        assert!(settings_with_modes(&xml, &[]).is_err());
        assert!(settings_with_modes("<invalid/>", &[]).is_err());
    }

    #[test]
    fn installer_adds_each_connected_desktop_size_once_and_preserves_existing_modes() {
        let sizes = [(3840, 2160), (1600, 2560), (2560, 1600), (1600, 2560)];
        let updated = settings_with_modes(DEFAULT_SETTINGS, &sizes).unwrap();
        assert!(mode_count(&updated) <= MAX_MODES);
        for (width, height) in [
            (1600, 2560),
            (2560, 1600),
            (1920, 1200),
            (2160, 1440),
            (2048, 1536),
            (2532, 1170),
            (2400, 1080),
        ] {
            let mode = format!("<width>{width}</width><height>{height}</height>");
            assert_eq!(updated.matches(&mode).count(), 1, "{mode}");
        }
        assert_eq!(updated.matches("<width>3840</width>").count(), 1);
        assert_eq!(settings_with_modes(&updated, &sizes).unwrap(), updated);
    }

    #[test]
    fn corrects_stock_global_rates_without_removing_30hz_or_custom_settings() {
        let corrected = settings_with_modes(DEFAULT_SETTINGS, &[]).unwrap();
        assert!(corrected.contains("<g_refresh_rate>240</g_refresh_rate>"));
        assert!(!corrected.contains("<g_refresh_rate>244</g_refresh_rate>"));
        assert!(corrected.contains("<g_refresh_rate>144</g_refresh_rate>"));
        assert_eq!(
            corrected.matches("<refresh_rate>30</refresh_rate>").count(),
            5
        );
        assert_eq!(settings_with_modes(&corrected, &[]).unwrap(), corrected);

        // A previous install may have additional desktop sizes and user preferences.
        let existing = DEFAULT_SETTINGS
            .replace("</resolutions>", "<resolution><width>3440</width><height>1440</height><refresh_rate>75</refresh_rate></resolution></resolutions>")
            .replace("<logging>false", "<logging>true");
        let upgraded = settings_with_modes(&existing, &[]).unwrap();
        assert!(upgraded.contains("<g_refresh_rate>240"));
        assert!(upgraded.contains("<logging>true"));
        assert!(upgraded.contains("<width>3440</width><height>1440</height><refresh_rate>75"));
        assert_eq!(upgraded.matches("<width>3440</width>").count(), 1);
        assert!(upgraded.contains("<width>2560</width><height>1600</height>"));
        assert_eq!(settings_with_modes(&upgraded, &[]).unwrap(), upgraded);

        let customized =
            existing.replace("</global>", "<g_refresh_rate>75</g_refresh_rate></global>");
        let merged = settings_with_modes(&customized, &[]).unwrap();
        assert!(mode_count(&merged) <= MAX_MODES);
        assert_eq!(
            merged.split_once("</global>").unwrap().0,
            customized.split_once("</global>").unwrap().0
        );
    }
}
