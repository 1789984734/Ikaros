//! scrcpy 进程窗口就绪检测与进程树清理

use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};

/// 当前平台是否支持探测子进程的可见窗口
pub fn supports_window_detection() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// 检查指定 PID 是否已创建可见的普通应用窗口
#[cfg(target_os = "macos")]
pub fn process_has_visible_window(pid: u32) -> bool {
    use objc2_core_foundation::{CFDictionary, CFString, CFType};
    use objc2_core_graphics::{
        kCGNullWindowID, kCGWindowLayer, kCGWindowOwnerPID, CGWindowListCopyWindowInfo,
        CGWindowListOption,
    };

    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(windows) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
        return false;
    };
    let target_pid = i64::from(pid);
    // SAFETY: CGWindowListCopyWindowInfo 返回的元素均为包含窗口属性字典的 CFDictionary。
    let dicts = unsafe { windows.cast_unchecked::<CFDictionary<CFString, CFType>>() };
    dicts.iter().any(|entry| {
        let owner_pid = dictionary_i64(&entry, unsafe { kCGWindowOwnerPID });
        let layer = dictionary_i64(&entry, unsafe { kCGWindowLayer });
        owner_pid == Some(target_pid) && layer == Some(0)
    })
}

#[cfg(target_os = "macos")]
fn dictionary_i64(
    dict: &objc2_core_foundation::CFDictionary<
        objc2_core_foundation::CFString,
        objc2_core_foundation::CFType,
    >,
    key: &objc2_core_foundation::CFString,
) -> Option<i64> {
    let value = dict.get(key)?;
    value
        .downcast_ref::<objc2_core_foundation::CFNumber>()?
        .as_i64()
}

/// 检查指定 PID 是否已创建可见窗口（Windows 实现）
#[cfg(target_os = "windows")]
pub fn process_has_visible_window(pid: u32) -> bool {
    type Hwnd = *mut core::ffi::c_void;
    type Lparam = isize;
    type Bool = i32;

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            enum_func: unsafe extern "system" fn(Hwnd, Lparam) -> Bool,
            lparam: Lparam,
        ) -> Bool;
        fn IsWindowVisible(hwnd: Hwnd) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
    }

    struct SearchState {
        target_pid: u32,
        found: bool,
    }

    unsafe extern "system" fn visit_window(hwnd: Hwnd, lparam: Lparam) -> Bool {
        // SAFETY: lparam 指向当前调用栈上的有效 SearchState。
        let state = unsafe { &mut *(lparam as *mut SearchState) };
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut window_pid = 0_u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut window_pid) };
        if window_pid == state.target_pid {
            state.found = true;
            return 0;
        }
        1
    }

    let mut state = SearchState {
        target_pid: pid,
        found: false,
    };
    unsafe {
        let _ = EnumWindows(visit_window, (&mut state as *mut SearchState) as Lparam);
    }
    state.found
}

/// 其他平台暂不支持原生窗口探测
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn process_has_visible_window(_pid: u32) -> bool {
    false
}

/// 请求 scrcpy 优雅退出并在超时时间内等待其结束
pub async fn request_graceful_shutdown(
    child: &mut Child,
    pid: u32,
    wait_timeout: Duration,
) -> bool {
    #[cfg(unix)]
    let command = Some(unix_kill_command("-TERM", pid.to_string()));
    #[cfg(windows)]
    let command = windows_taskkill_command(pid, false);

    let Some(command) = command else {
        return false;
    };
    run_and_wait_exit(command, child, wait_timeout).await
}

/// 停止 scrcpy 及其进程组中的子进程（如 adb push）
pub async fn stop_process_tree(child: &mut Child, pid: u32, graceful: bool) {
    if graceful {
        let _ = request_graceful_shutdown(child, pid, Duration::from_secs(2)).await;
        kill_process_group(pid).await;
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        return;
    }

    #[cfg(unix)]
    {
        let command = unix_kill_command("-TERM", format!("-{pid}"));
        if run_and_wait_exit(command, child, Duration::from_millis(300)).await {
            kill_process_group(pid).await;
            return;
        }
    }
    #[cfg(windows)]
    if request_graceful_shutdown(child, pid, Duration::from_millis(300)).await {
        return;
    }

    kill_process_tree(child, pid).await;
}

/// 强制终止整个进程组并确保主进程已回收
pub async fn kill_process_tree(child: &mut Child, pid: u32) {
    kill_process_group(pid).await;
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

async fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    let command = Some(unix_kill_command("-KILL", format!("-{pid}")));
    #[cfg(windows)]
    let command = windows_taskkill_command(pid, true);

    if let Some(mut command) = command {
        let _ = command.status().await;
    }
}

async fn run_and_wait_exit(
    mut command: Command,
    child: &mut Child,
    wait_timeout: Duration,
) -> bool {
    tokio::time::timeout(wait_timeout, async {
        if command.status().await.is_ok_and(|status| status.success()) {
            child.wait().await.is_ok()
        } else {
            false
        }
    })
    .await
    .unwrap_or(false)
}

#[cfg(unix)]
fn unix_kill_command(signal: &str, target: String) -> Command {
    let mut command = Command::new("/bin/kill");
    command.args([signal, "--", &target]);
    configure_helper_command(&mut command);
    command
}

#[cfg(windows)]
fn windows_taskkill_command(pid: u32, force: bool) -> Option<Command> {
    let system_root = std::env::var_os("SystemRoot")?;
    let taskkill = std::path::PathBuf::from(system_root).join("System32/taskkill.exe");
    let mut command = Command::new(taskkill);
    command.args(["/PID", &pid.to_string(), "/T"]);
    if force {
        command.arg("/F");
    }
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    configure_helper_command(&mut command);
    Some(command)
}

fn configure_helper_command(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
}
