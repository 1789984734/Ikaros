use super::*;
use crate::mvi::state::ApkInstallItemStatus;
use async_trait::async_trait;
use ikaros_adb::AdbClient;
use ikaros_domain::{AppFilterType, AppInfo, Device, DeviceStatus, DomainError, PackageRepository};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

#[derive(Debug)]
struct RecordedInstall {
    serial: String,
    paths: Vec<PathBuf>,
    contents: Vec<Vec<u8>>,
}

struct RecordingPackages {
    calls: Mutex<Vec<RecordedInstall>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    started: mpsc::UnboundedSender<usize>,
    block_first: bool,
    release_first: Notify,
}

impl RecordingPackages {
    fn new(block_first: bool) -> (Arc<Self>, mpsc::UnboundedReceiver<usize>) {
        let (started, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                started,
                block_first,
                release_first: Notify::new(),
            }),
            rx,
        )
    }

    fn calls(&self) -> MutexGuard<'_, Vec<RecordedInstall>> {
        self.calls.lock().unwrap()
    }

    fn release(&self) {
        self.release_first.notify_one();
    }
}

struct ActiveInstall<'a>(&'a AtomicUsize);

impl Drop for ActiveInstall<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl PackageRepository for RecordingPackages {
    async fn list_packages(&self, _: &str, _: AppFilterType) -> Result<Vec<AppInfo>, DomainError> {
        unreachable!()
    }

    async fn get_package_detail(&self, _: &str, _: &str) -> Result<(String, String), DomainError> {
        unreachable!()
    }

    async fn install_apks(&self, serial: &str, paths: &[PathBuf]) -> Result<(), DomainError> {
        let attempt = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(RecordedInstall {
                serial: serial.to_string(),
                paths: paths.to_vec(),
                contents: paths
                    .iter()
                    .map(|path| std::fs::read(path).unwrap_or_default())
                    .collect(),
            });
            calls.len()
        };
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        let _active = ActiveInstall(&self.active);
        let _ = self.started.send(attempt);
        if self.block_first && attempt == 1 {
            self.release_first.notified().await;
        }
        if paths
            .iter()
            .any(|path| path.file_name().is_some_and(|name| name == "bad.apk"))
        {
            Err(DomainError::Other("模拟安装失败".into()))
        } else {
            Ok(())
        }
    }

    async fn uninstall_package(&self, _: &str, _: &str, _: bool) -> Result<(), DomainError> {
        unreachable!()
    }

    async fn clear_package_data(&self, _: &str, _: &str) -> Result<(), DomainError> {
        unreachable!()
    }

    async fn launch_package(&self, _: &str, _: &str) -> Result<(), DomainError> {
        unreachable!()
    }

    async fn stop_package(&self, _: &str, _: &str) -> Result<(), DomainError> {
        unreachable!()
    }
}

fn device(serial: &str) -> Device {
    Device {
        serial: serial.into(),
        status: DeviceStatus::Device,
        model: None,
        product: None,
        device: None,
        is_usb: false,
        transport_id: None,
    }
}

fn store(
    repo: Arc<RecordingPackages>,
    serials: &[&str],
) -> (
    AppStore,
    mpsc::UnboundedReceiver<AppIntent>,
    tempfile::TempDir,
) {
    let directory = tempfile::tempdir().unwrap();
    let adb = Arc::new(AdbClient::new("127.0.0.1:1".parse().unwrap()));
    let (tx, rx) = mpsc::unbounded_channel();
    let mut store = AppStore::new(
        Arc::new(DeviceUseCases::new(adb.clone())),
        Arc::new(FileUseCases::new(adb.clone())),
        Arc::new(AppUseCases::new(repo)),
        Arc::new(LogcatUseCases::new(adb.clone())),
        tx,
        directory.path().join("logs"),
        Arc::new(PerformanceUseCases::new(adb)),
    );
    store.state.devices = serials.iter().map(|serial| device(serial)).collect();
    (store, rx, directory)
}

async fn next_intent(rx: &mut mpsc::UnboundedReceiver<AppIntent>) -> AppIntent {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let intent = rx.recv().await.unwrap();
            if !matches!(intent, AppIntent::LogRecordingUpdated { .. }) {
                return intent;
            }
        }
    })
    .await
    .unwrap()
}

async fn drive_until_finished(store: &mut AppStore, rx: &mut mpsc::UnboundedReceiver<AppIntent>) {
    loop {
        let intent = next_intent(rx).await;
        let finished = matches!(intent, AppIntent::ApkInstallBatchFinished { .. });
        assert!(store.state.apk_install_batch.as_ref().unwrap().is_running);
        store.dispatch(intent).await;
        if finished {
            return;
        }
    }
}

#[tokio::test]
async fn successful_install_closes_the_panel_only_when_the_batch_finishes() {
    let (repo, _started) = RecordingPackages::new(false);
    let (mut store, mut rx, _directory) = store(repo, &["device-a"]);
    store
        .dispatch(AppIntent::InstallPackages(vec![PathBuf::from(
            "/tmp/good.apk",
        )]))
        .await;

    drive_until_finished(&mut store, &mut rx).await;

    assert!(store.state.apk_install_batch.is_none());
    assert!(store.state.status_message.contains("1 个全部成功"));
    assert!(matches!(
        next_intent(&mut rx).await,
        AppIntent::LoadPackages(AppFilterType::All)
    ));
}

#[tokio::test]
async fn batch_installs_sequentially_and_continues_after_failure() {
    let (repo, mut started) = RecordingPackages::new(false);
    let (mut store, mut rx, _directory) = store(repo.clone(), &["device-a"]);
    let paths = vec![
        PathBuf::from("/tmp/good.apk"),
        PathBuf::from("/tmp/bad.apk"),
        PathBuf::from("/tmp/last.apk"),
    ];

    store
        .dispatch(AppIntent::InstallPackages(paths.clone()))
        .await;
    store.state.devices = vec![device("device-b")];
    for attempt in 1..=3 {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), started.recv())
                .await
                .unwrap(),
            Some(attempt)
        );
    }
    drive_until_finished(&mut store, &mut rx).await;

    let calls = repo.calls();
    let actual = calls
        .iter()
        .map(|call| (call.serial.clone(), call.paths[0].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        paths
            .iter()
            .map(|path| ("device-a".to_string(), path.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(repo.max_active.load(Ordering::SeqCst), 1);
    let batch = store.state.apk_install_batch.as_ref().unwrap();
    assert!(!batch.is_running);
    assert_eq!(batch.success_count(), 2);
    assert_eq!(batch.failed_count(), 1);
    assert_eq!(
        batch
            .items
            .iter()
            .map(|item| item.status)
            .collect::<Vec<_>>(),
        vec![
            ApkInstallItemStatus::Succeeded,
            ApkInstallItemStatus::Failed,
            ApkInstallItemStatus::Succeeded,
        ]
    );
    assert!(batch.items[1]
        .error
        .as_deref()
        .is_some_and(|error| error.contains("模拟安装失败")));
    assert!(store.state.status_message.contains("成功 2 个，失败 1 个"));
    assert!(matches!(
        next_intent(&mut rx).await,
        AppIntent::LoadPackages(AppFilterType::All)
    ));
}

#[tokio::test]
async fn active_batch_rejects_reentry_and_cancellation_skips_pending_items() {
    let (repo, mut started) = RecordingPackages::new(true);
    let (mut store, mut rx, _directory) = store(repo.clone(), &["device-a"]);
    let paths = vec![
        PathBuf::from("/tmp/first.apk"),
        PathBuf::from("/tmp/second.apk"),
        PathBuf::from("/tmp/third.apk"),
    ];
    store
        .dispatch(AppIntent::InstallPackages(paths.clone()))
        .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), started.recv())
            .await
            .unwrap(),
        Some(1)
    );

    store
        .dispatch(AppIntent::InstallPackages(vec![PathBuf::from(
            "/tmp/other.apk",
        )]))
        .await;
    assert_eq!(
        store.state.apk_install_batch.as_ref().unwrap().items.len(),
        3
    );
    assert!(store.state.status_message.contains("已有应用安装批次"));
    store.dispatch(AppIntent::DismissApkInstallPanel).await;
    assert!(store.state.apk_install_batch.is_some());

    store.dispatch(AppIntent::CancelApkInstalls).await;
    assert!(
        store
            .state
            .apk_install_batch
            .as_ref()
            .unwrap()
            .cancel_requested
    );
    repo.release();
    drive_until_finished(&mut store, &mut rx).await;

    assert_eq!(repo.calls().len(), 1);
    let batch = store.state.apk_install_batch.as_ref().unwrap();
    assert!(!batch.is_running);
    assert_eq!(batch.success_count(), 1);
    assert_eq!(batch.cancelled_count(), 2);
    assert_eq!(
        batch
            .items
            .iter()
            .map(|item| item.status)
            .collect::<Vec<_>>(),
        vec![
            ApkInstallItemStatus::Succeeded,
            ApkInstallItemStatus::Cancelled,
            ApkInstallItemStatus::Cancelled,
        ]
    );
    assert!(store.state.status_message.contains("取消 2 个"));

    store.dispatch(AppIntent::DismissApkInstallPanel).await;
    assert!(store.state.apk_install_batch.is_none());
}

#[tokio::test]
async fn apk_and_apkm_files_share_one_batch_and_clean_extracted_splits() {
    let (repo, _started) = RecordingPackages::new(false);
    let (mut store, mut rx, _directory) = store(repo.clone(), &["device-a"]);
    let packages = tempfile::tempdir().unwrap();
    let plain_apk = packages.path().join("普通 应用.ApK");
    let apkm = packages.path().join("分包 应用.APKM");
    std::fs::write(&plain_apk, b"plain").unwrap();
    let file = std::fs::File::create(&apkm).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    use std::io::Write;
    writer
        .start_file("base.apk", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"base").unwrap();
    writer
        .start_file(
            "split_config.arm64_v8a.apk",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    writer.write_all(b"arm64").unwrap();
    writer.finish().unwrap();

    store
        .dispatch(AppIntent::InstallPackages(vec![plain_apk.clone(), apkm]))
        .await;
    drive_until_finished(&mut store, &mut rx).await;

    let extracted_paths = {
        let calls = repo.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].paths, vec![plain_apk]);
        assert_eq!(calls[0].contents, vec![b"plain".to_vec()]);
        assert_eq!(calls[1].paths.len(), 2);
        assert_eq!(calls[1].paths[0].file_name().unwrap(), "base.apk");
        assert_eq!(calls[1].contents, vec![b"base".to_vec(), b"arm64".to_vec()]);
        calls[1].paths.clone()
    };
    assert!(extracted_paths.iter().all(|path| !path.exists()));
    assert!(store.state.apk_install_batch.is_none());
    assert!(store.state.status_message.contains("2 个全部成功"));
}
