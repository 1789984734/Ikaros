use crate::mvi::state::{ApkInstallItemStatus, AppViewState};
use crate::{ApkInstallItemData, App, AppWindow};
use slint::{ComponentHandle, ModelRc, VecModel};

pub fn apply(ui: &AppWindow, state: &AppViewState) {
    let app = ui.global::<App>();
    let Some(batch) = state.apk_install_batch.as_ref() else {
        app.set_apk_install_visible(false);
        app.set_apk_install_running(false);
        app.set_apk_install_cancel_requested(false);
        app.set_apk_install_current_index(-1);
        app.set_apk_install_items(ModelRc::default());
        return;
    };

    let total = batch.items.len();
    let success = batch.success_count();
    let failed = batch.failed_count();
    let cancelled = batch.cancelled_count();
    let title = if batch.is_running {
        match batch.current_index {
            Some(index) => format!("正在安装 ({}/{})", index + 1, total),
            None => format!("准备安装 {total} 个安装包"),
        }
    } else if cancelled > 0 {
        "应用安装已取消".to_string()
    } else {
        "应用批量安装完成".to_string()
    };
    let summary = if cancelled > 0 {
        format!("共 {total} 个 · 成功 {success} · 失败 {failed} · 取消 {cancelled}")
    } else {
        format!("共 {total} 个 · 成功 {success} · 失败 {failed}")
    };
    let items: Vec<ApkInstallItemData> = batch
        .items
        .iter()
        .map(|item| ApkInstallItemData {
            file_name: item.file_name.clone().into(),
            path: item.path.to_string_lossy().into_owned().into(),
            status: status_code(item.status),
            error: item.error.clone().unwrap_or_default().into(),
        })
        .collect();

    app.set_apk_install_visible(true);
    app.set_apk_install_running(batch.is_running);
    app.set_apk_install_cancel_requested(batch.cancel_requested);
    app.set_apk_install_title(title.into());
    app.set_apk_install_target(batch.serial.clone().into());
    app.set_apk_install_summary(summary.into());
    app.set_apk_install_progress(if total == 0 {
        1.0
    } else {
        batch.settled_count() as f32 / total as f32
    });
    app.set_apk_install_items(ModelRc::from(std::rc::Rc::new(VecModel::from(items))));
    app.set_apk_install_current_index(batch.current_index.map_or(-1, |index| index as i32));
}

fn status_code(status: ApkInstallItemStatus) -> i32 {
    match status {
        ApkInstallItemStatus::Pending => 0,
        ApkInstallItemStatus::Installing => 1,
        ApkInstallItemStatus::Succeeded => 2,
        ApkInstallItemStatus::Failed => 3,
        ApkInstallItemStatus::Cancelled => 4,
    }
}

#[cfg(test)]
#[path = "apk_install_ui_tests.rs"]
mod ui_tests;
