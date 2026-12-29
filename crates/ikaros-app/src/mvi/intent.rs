use crate::{scrcpy::ScrcpyLaunchOptions, scrcpy_recovery::RecoveryStep};
use ikaros_domain::{
    AppFilterType, AppInfo, Device, DeviceDetail, LogEntry, LogLevel, RemoteFile, TransferProgress,
};

/// MVI 中的 Intent（意图 / 行为）
#[derive(Debug, Clone)]
pub enum AppIntent {
    TogglePerformance,
    SelectPerformancePackage(String),
    PerformancePackagesLoaded {
        serial: String,
        result: Result<Vec<String>, String>,
    },
    PerformanceSampled {
        generation: u64,
        sample: ikaros_domain::PerformanceSample,
    },
    PerformanceFailed {
        generation: u64,
        error: String,
    },
    StopAdbService,
    RestartAdbService,
    AdbServiceFinished {
        paused: bool,
        result: Result<&'static str, String>,
    },
    /// 刷新在线设备列表
    RefreshDevices,
    /// 收到设备列表变化（如热插拔或初次拉取成功）
    DevicesUpdated(Vec<Device>),
    /// 手动刷新时，即使设备状态未变化也重新读取详情
    DevicesRefreshed(Vec<Device>),
    /// 当前 ADB 监听通道中断，后续服务可能重用传输 ID
    DeviceTrackingLost,
    /// 用户在界面上选中了某台设备
    SelectDevice(usize),
    /// 加载指定设备的详情信息
    LoadDeviceDetail(String),
    /// 设备详情加载完成
    DeviceDetailLoaded(DeviceDetail),
    /// 切换标签面板
    SwitchTab(i32),
    /// 执行 Shell 命令行
    ExecuteShell(String),
    /// 中断当前正在流式输出的终端命令
    InterruptShell,
    /// Shell 输出更新
    ShellOutputReceived(String),
    /// 流式 Shell 命令执行结束（断开或 EOF），generation 用于作废过期结果
    ShellCommandFinished {
        generation: u64,
        error: Option<String>,
    },
    /// 状态提示消息变更
    SetStatusMessage {
        message: String,
        is_busy: bool,
    },

    // ========== 投屏交互意图 ==========
    /// 使用 UI 收集的参数启动内置 scrcpy 客户端
    StartMirroring {
        serial: String,
        options: ScrcpyLaunchOptions,
    },
    /// 停止当前选中设备的投屏
    StopMirroring {
        serial: String,
    },
    /// 投屏窗口已就绪
    ScrcpyReady {
        serial: String,
        pid: u32,
    },
    /// 投屏启动超时仍未检测到窗口
    ScrcpyStartTimedOut {
        serial: String,
        pid: u32,
    },
    /// 指定设备的 scrcpy 进程退出，忽略已被替换会话的通知。
    ScrcpyExited {
        serial: String,
        pid: u32,
        error: Option<String>,
    },
    ScrcpyRecoveryRequested {
        serial: String,
        pid: u32,
        options: ScrcpyLaunchOptions,
        next: RecoveryStep,
    },
    ScrcpyRecoveryBlocked {
        serial: String,
        pid: u32,
    },

    // ========== 文件管理交互意图 ==========
    /// 浏览指定远程目录
    BrowseDirectory(String),
    /// 目录数据加载完成
    DirectoryLoaded {
        serial: String,
        generation: u64,
        current_path: String,
        files: Vec<RemoteFile>,
    },
    DirectoryLoadFailed {
        serial: String,
        generation: u64,
        message: String,
    },
    /// 为路径输入查询目录提示。
    CompleteFilePath(String),
    FilePathCompletionsLoaded {
        serial: String,
        generation: u64,
        choices: Vec<String>,
    },
    /// 返回上一级目录
    NavigateUpDirectory,
    /// 进入某个子目录
    EnterDirectory(String),
    /// 拉取远程文件到本地
    PullRemoteFile {
        remote_path: String,
        local_target: String,
    },
    /// 将选中的本地文件或文件夹作为一个批次上传到远程目录
    PushLocalPaths {
        local_paths: Vec<std::path::PathBuf>,
        remote_directory: String,
    },
    /// 整个上传批次结束（成功、失败或取消）
    UploadCompleted {
        serial: String,
        message: String,
    },
    /// 删除远程文件或目录
    DeleteRemoteFile(String),
    /// 重命名远程文件或目录（同目录内改名）
    RenameRemoteFile {
        old_path: String,
        new_name: String,
    },
    /// 在当前目录创建新文件夹
    CreateRemoteDirectory(String),
    /// 远程文件操作（删除/重命名/建目录）完成
    FileOpCompleted {
        action: String,
        result: Result<(), String>,
        refresh_dir: Option<String>,
    },
    /// 传输进度更新
    TransferProgressUpdated(TransferProgress),
    /// 设置文件列表排序键（点击同一列时切换升降序）
    SetFileSort(i32),
    /// 请求取消当前进行中的文件传输
    CancelTransfer,
    /// 传输任务已结束（成功/失败/取消），store 释放取消句柄
    TransferSettled,

    // ========== 应用包管理交互意图 ==========
    /// 加载应用列表
    LoadPackages(AppFilterType),
    /// 应用列表加载完成
    PackagesLoaded {
        serial: String,
        filter: AppFilterType,
        result: Result<Vec<AppInfo>, String>,
    },
    /// 设置应用名或包名搜索词
    SetAppSearchQuery(String),
    /// 启动应用
    LaunchApp(String),
    /// 强制停止应用
    StopApp(String),
    /// 清除应用数据
    ClearAppData(String),
    /// 卸载应用
    UninstallApp(String),
    /// 指定设备的卸载操作完成。
    AppUninstalled {
        serial: String,
        package_name: String,
        result: Result<(), String>,
    },
    /// 提取/备份 APK 到本地
    ExtractApk {
        remote_apk_path: String,
        package_name: String,
    },
    /// 将一次拖放的本地 APK / APKM 文件作为批次顺序安装；批次进行中时追加到当前队列
    InstallPackages(Vec<std::path::PathBuf>),
    ApkInstallItemFinished {
        batch_id: u64,
        index: usize,
        result: Result<(), String>,
    },
    /// 当前安装包完成后取消所有等待中的安装
    CancelApkInstalls,
    DismissApkInstallPanel,

    // ========== 无线调试交互意图 ==========
    /// 连接一台已开启无线调试的远程设备（ip:port）
    WirelessConnect(String),
    /// 断开一台远程无线设备
    WirelessDisconnect(String),
    /// 断开当前选中的远程无线设备
    DisconnectCurrentDevice,
    /// 从最近连接中删除指定地址
    RemoveWirelessHistory(String),
    /// 将当前 USB 设备切换到 TCP 无线模式并自动回连
    EnableWirelessMode,

    // ========== 设备快捷工具意图 ==========
    /// 截取当前设备屏幕并保存到本地
    CaptureScreenshot,
    /// 使用 scrcpy 开始不限定时长的设备录屏
    StartScreenRecording,
    /// 手动停止当前录屏并完成视频封装
    StopScreenRecording,
    /// 当前录屏进程已结束并返回保存结果
    ScreenRecordingFinished {
        serial: String,
        message: String,
    },
    /// 生成 zip 格式 Bug 报告并保存到本地
    CaptureBugreport,

    // ========== 导出意图 ==========
    /// 导出性能监控历史为 CSV
    ExportPerformanceCsv,
    /// 导出当前筛选后的日志为 .log 文件
    ExportFilteredLogs,

    // ========== Logcat 日志交互意图 ==========
    /// 启动 Logcat 日志流
    StartLogcatStream,
    /// 停止 Logcat 日志流
    StopLogcatStream,
    /// 开启本地记录，或关闭并清理本功能生成的日志文件。
    SetLogRecording(bool),
    /// 后台记录任务返回实际状态。
    LogRecordingUpdated {
        enabled: bool,
        error: Option<String>,
    },
    OpenLogRecordingDirectory,
    /// 接收到同一会话的一批日志
    LogEntriesReceived {
        generation: u64,
        entries: Vec<LogEntry>,
    },
    /// 日志流结束或连接失败
    LogcatStreamEnded {
        generation: u64,
        error: Option<String>,
    },
    /// 设备日志清理完成后，按当前会话决定是否恢复抓取
    LogcatCleared {
        generation: u64,
        resume: bool,
        error: Option<String>,
    },
    /// 设置日志过滤级别
    SetLogLevelFilter(Option<LogLevel>),
    /// 设置关键字搜索
    SetLogSearchQuery(String),
    /// 立即或在防抖后将筛选条件记录到最近历史
    CommitLogFilterHistory {
        generation: Option<u64>,
        query: String,
        force: bool,
    },
    /// 从下拉历史选择筛选条件并提升到首位
    SelectLogFilterHistory(String),
    /// 删除单条最近筛选历史
    RemoveLogFilterHistory(String),
    /// 清空全部最近筛选历史
    ClearLogFilterHistory,
    /// Append a structured filter from a log cell's context menu.
    AddLogFilter {
        field: String,
        value: String,
    },
    /// 清空日志
    ClearLogs,
}
