//! 只列出当前 Slint 渲染器能识别的字体族，沿用它的字体缓存。
use crate::{app_config, AppWindow, FontRole, Fonts};
use slint::fontique_011::{fontique::GenericFamily, shared_collection};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

pub fn bind(ui: &AppWindow, config: &app_config::AppConfig) {
    let mut collection = shared_collection();
    let mono = collection.generic_families(GenericFamily::Monospace).next();
    if let Some(name) = mono.and_then(|id| collection.family_name(id)) {
        ui.global::<Fonts>().set_default_code(name.into());
    }
    let families = sorted_families(collection.family_names());
    bind_preferences(ui, config, families, app_config::config_file_path());
}

fn sorted_families<'a>(names: impl Iterator<Item = &'a str>) -> Vec<SharedString> {
    let mut families: Vec<SharedString> = names
        .filter(|name| !name.trim().is_empty() && !name.starts_with(['.', '@']))
        .map(SharedString::from)
        .collect();
    families.sort_by_cached_key(|name| name.to_lowercase());
    families.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    families
}

// 无搜索条件时将当前字体和默认选项置顶。空字符串表示跟随默认值。
fn search(families: &[SharedString], query: &str, current: &str) -> Vec<SharedString> {
    let query = query.trim().to_lowercase();
    if !query.is_empty() {
        let mut hits: Vec<_> = families
            .iter()
            .filter_map(|name| name.to_lowercase().find(&query).map(|pos| (pos, name)))
            .collect();
        // 同等匹配保持原有字母顺序，名称以查询开头的排在最前。
        hits.sort_by_key(|(pos, _)| *pos);
        return hits.into_iter().map(|(_, name)| name.clone()).collect();
    }
    let mut choices = Vec::with_capacity(families.len() + 1);
    if !current.is_empty() {
        choices.push(current.into());
    }
    choices.push(SharedString::default());
    choices.extend(
        families
            .iter()
            .filter(|name| name.as_str() != current)
            .cloned(),
    );
    choices
}

pub(super) fn bind_preferences(
    ui: &AppWindow,
    config: &app_config::AppConfig,
    families: Vec<SharedString>,
    path: Option<PathBuf>,
) {
    let fonts = ui.global::<Fonts>();
    let restore = |saved: &Option<String>| {
        families
            .iter()
            .find(|name| Some(name.as_str()) == saved.as_deref())
            .cloned()
            .unwrap_or_default()
    };
    fonts.set_ui_family(restore(&config.ui_font));
    fonts.set_code_family(restore(&config.code_font));
    apply_size(&fonts, FontRole::Interface, config.ui_font_size);
    apply_size(&fonts, FontRole::Code, config.code_font_size);
    fonts.on_search(move |query, current| {
        ModelRc::from(Rc::new(VecModel::from(search(&families, &query, &current))))
    });

    let weak = ui.as_weak();
    let family_path = path.clone();
    fonts.on_select(move |role, family| {
        let Some(ui) = weak.upgrade() else { return };
        let fonts = ui.global::<Fonts>();
        let saved = (!family.is_empty()).then(|| family.to_string());
        match role {
            FontRole::Interface => fonts.set_ui_family(family),
            FontRole::Code => fonts.set_code_family(family),
        }
        save(&fonts, family_path.as_deref(), |config| match role {
            FontRole::Interface => config.ui_font = saved,
            FontRole::Code => config.code_font = saved,
        });
    });

    let weak = ui.as_weak();
    fonts.on_resize(move |role, size| {
        let Some(ui) = weak.upgrade() else { return };
        let fonts = ui.global::<Fonts>();
        let saved = apply_size(&fonts, role, Some(size));
        save(&fonts, path.as_deref(), |config| match role {
            FontRole::Interface => config.ui_font_size = saved,
            FontRole::Code => config.code_font_size = saved,
        });
    });
}

fn apply_size(fonts: &Fonts<'_>, role: FontRole, size: Option<i32>) -> Option<i32> {
    let range = match role {
        FontRole::Interface => fonts.get_ui_range(),
        FontRole::Code => fonts.get_code_range(),
    };
    let size = size
        .unwrap_or(range.normal)
        .clamp(range.minimum, range.maximum);
    match role {
        FontRole::Interface => fonts.set_ui_size(size),
        FontRole::Code => fonts.set_code_size(size),
    }
    (size != range.normal).then_some(size)
}

fn save(fonts: &Fonts<'_>, path: Option<&Path>, change: impl FnOnce(&mut app_config::AppConfig)) {
    let Some(path) = path else {
        fonts.set_save_failed(true);
        return;
    };
    let result = app_config::try_update_at(path, change);
    fonts.set_save_failed(result.is_err());
    if let Err(error) = result {
        tracing::warn!("保存字体配置失败: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_prioritizes_prefixes_and_pins_current_and_default_once() {
        let names = sorted_families(
            [
                "苹方-简",
                "Menlo",
                "Bodoni Ornaments",
                "Menlo",
                "@Vertical",
                ".Private",
                "",
            ]
            .into_iter(),
        );
        assert_eq!(search(&names, " MeN ", ""), ["Menlo", "Bodoni Ornaments"]);
        assert_eq!(search(&names, "苹方", "Menlo"), ["苹方-简"]);
        assert!(search(&names, "missing", "Menlo").is_empty());
        assert_eq!(
            search(&names, "", "Menlo"),
            ["Menlo", "", "Bodoni Ornaments", "苹方-简"]
        );
        assert_eq!(
            search(&names, " ", ""),
            ["", "Bodoni Ornaments", "Menlo", "苹方-简"]
        );
    }
}
