//! 系统文件拖拽安装 APK / APKM。
//!
//! Slint 1.18 的 winit 后端不会把操作系统的文件拖放投递给 `DropArea`，
//! 因此这里直接消费 winit 的原生窗口事件，复用 MVI 的批量安装意图完成安装。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use i_slint_backend_winit::winit::event::WindowEvent;
use slint::ComponentHandle;
use tokio::sync::mpsc::UnboundedSender;

use crate::{App, AppIntent, AppWindow};

const DROP_BATCH_DELAY: Duration = Duration::from_millis(100);

#[derive(Default)]
struct PendingDrops {
    generation: u64,
    paths: Vec<PathBuf>,
}

/// winit 每个窗口只有一个事件过滤器。macOS 由 `macos_window::bind` 转发事件。
#[cfg(target_os = "windows")]
pub fn bind(ui: &AppWindow, tx: UnboundedSender<AppIntent>) {
    use i_slint_backend_winit::{EventResult, WinitWindowAccessor};

    let mut on_event = handler(ui, tx);
    ui.window().on_winit_window_event(move |_, event| {
        on_event(event);
        EventResult::Propagate
    });
}

/// 把窗口级文件拖放事件转换成悬停反馈与安装意图。
pub fn handler(ui: &AppWindow, tx: UnboundedSender<AppIntent>) -> impl FnMut(&WindowEvent) {
    let ui = ui.as_weak();
    let pending = Arc::new(Mutex::new(PendingDrops::default()));
    move |event| match event {
        WindowEvent::HoveredFile(path) => {
            if is_install_package(path) {
                set_hover(&ui, true);
            }
        }
        WindowEvent::HoveredFileCancelled => set_hover(&ui, false),
        WindowEvent::DroppedFile(path) => {
            set_hover(&ui, false);
            if is_install_package(path) {
                queue_drop(&pending, path.clone(), &tx);
            }
        }
        _ => {}
    }
}

fn queue_drop(pending: &Arc<Mutex<PendingDrops>>, path: PathBuf, tx: &UnboundedSender<AppIntent>) {
    let generation = {
        let mut pending = pending.lock().unwrap();
        if !pending.paths.contains(&path) {
            pending.paths.push(path);
        }
        pending.generation = pending.generation.wrapping_add(1);
        pending.generation
    };
    let pending = Arc::clone(pending);
    let tx = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(DROP_BATCH_DELAY).await;
        let paths = {
            let mut pending = pending.lock().unwrap();
            if pending.generation != generation {
                return;
            }
            std::mem::take(&mut pending.paths)
        };
        if !paths.is_empty() {
            let _ = tx.send(AppIntent::InstallPackages(paths));
        }
    });
}

fn is_install_package(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("apk") || extension.eq_ignore_ascii_case("apkm")
    })
}

fn set_hover(ui: &slint::Weak<AppWindow>, hovering: bool) {
    if let Some(ui) = ui.upgrade() {
        ui.global::<App>().set_apk_drag_hover(hovering);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PlatformError, WindowAdapter};
    use std::rc::Rc;

    struct TestPlatform;

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    #[test]
    fn apk_and_apkm_files_are_accepted() {
        assert!(is_install_package(Path::new("/tmp/demo.apk")));
        assert!(is_install_package(Path::new("/tmp/demo.APK")));
        assert!(is_install_package(Path::new("/tmp/demo.apkm")));
        assert!(is_install_package(Path::new("/tmp/demo.APKM")));
        assert!(!is_install_package(Path::new("/tmp/demo.apks")));
        assert!(!is_install_package(Path::new("/tmp/demo.zip")));
        assert!(!is_install_package(Path::new("/tmp/apk")));
    }

    #[tokio::test(start_paused = true)]
    async fn window_drop_events_drive_hover_and_install() {
        let _ = slint::platform::set_platform(Box::new(TestPlatform));
        let ui = AppWindow::new().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AppIntent>();
        let mut on_event = handler(&ui, tx);

        on_event(&WindowEvent::HoveredFile("/tmp/demo.apk".into()));
        assert!(ui.global::<App>().get_apk_drag_hover());
        on_event(&WindowEvent::HoveredFileCancelled);
        assert!(!ui.global::<App>().get_apk_drag_hover());
        on_event(&WindowEvent::HoveredFile("/tmp/demo.zip".into()));
        assert!(!ui.global::<App>().get_apk_drag_hover());

        on_event(&WindowEvent::DroppedFile("/tmp/demo.apk".into()));
        assert!(!ui.global::<App>().get_apk_drag_hover());
        tokio::task::yield_now().await;
        tokio::time::advance(DROP_BATCH_DELAY).await;
        match rx.recv().await {
            Some(AppIntent::InstallPackages(paths)) => {
                assert_eq!(paths, vec![PathBuf::from("/tmp/demo.apk")]);
            }
            other => panic!("期望收到 InstallPackages 意图, 实际: {other:?}"),
        }

        on_event(&WindowEvent::DroppedFile("/tmp/demo.zip".into()));
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn explorer_drag_preserves_paths_and_discards_cancelled_files() {
        let _ = slint::platform::set_platform(Box::new(TestPlatform));
        let ui = AppWindow::new().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut on_event = handler(&ui, tx);

        on_event(&WindowEvent::HoveredFile(r"C:\下载\取消安装.apk".into()));
        assert!(ui.global::<App>().get_apk_drag_hover());
        on_event(&WindowEvent::HoveredFileCancelled);
        assert!(!ui.global::<App>().get_apk_drag_hover());
        assert!(tokio::time::timeout(DROP_BATCH_DELAY * 2, rx.recv())
            .await
            .is_err());

        let apk = PathBuf::from(r"C:\下载\应用 测试.ApK");
        let apkm = PathBuf::from(r"C:\下载\分包 版本.APKM");
        let files = [
            apk.clone(),
            apkm.clone(),
            PathBuf::from(r"C:\下载\说明.txt"),
        ];
        for file in &files {
            on_event(&WindowEvent::HoveredFile(file.clone()));
        }
        assert!(ui.global::<App>().get_apk_drag_hover());
        for file in files {
            on_event(&WindowEvent::DroppedFile(file));
        }
        assert!(!ui.global::<App>().get_apk_drag_hover());
        let intent = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap();
        match intent {
            Some(AppIntent::InstallPackages(paths)) => assert_eq!(paths, vec![apk, apkm]),
            other => panic!("期望收到资源管理器拖入的安装包, 实际: {other:?}"),
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn consecutive_drop_events_form_one_filtered_batch() {
        let _ = slint::platform::set_platform(Box::new(TestPlatform));
        let ui = AppWindow::new().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AppIntent>();
        let mut on_event = handler(&ui, tx);
        let first = PathBuf::from("/tmp/first.apk");
        let second = PathBuf::from("/tmp/second.APKM");

        for path in [
            first.clone(),
            second.clone(),
            PathBuf::from("/tmp/notes.zip"),
            first.clone(),
        ] {
            on_event(&WindowEvent::DroppedFile(path));
        }
        tokio::task::yield_now().await;
        tokio::time::advance(DROP_BATCH_DELAY - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());

        tokio::time::advance(Duration::from_millis(1)).await;
        match rx.recv().await {
            Some(AppIntent::InstallPackages(paths)) => assert_eq!(paths, vec![first, second]),
            other => panic!("期望收到一个批量安装意图, 实际: {other:?}"),
        }
        assert!(rx.try_recv().is_err());
    }
}
