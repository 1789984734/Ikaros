//! 仅在建立连接和切换服务状态时持锁。已连接的长任务不会阻塞停止操作。
use crate::AdbClient;
use ikaros_domain::DomainError;
use std::{io::ErrorKind, time::Duration};
use tokio::{io::AsyncReadExt, net::TcpStream, process::Command, time::timeout};

impl AdbClient {
    pub(crate) async fn connect(&self) -> Result<TcpStream, DomainError> {
        let paused = self.paused.read().await;
        if *paused {
            return Err(paused_error());
        }
        if let Ok(stream) = self.open_socket().await {
            return Ok(stream);
        }
        drop(paused);

        // 升级为独占锁后重新检查，期间可能已有其他请求启动或停止了服务。
        let paused = self.paused.write().await;
        if *paused {
            return Err(paused_error());
        }
        self.connect_or_start().await
    }

    pub(crate) async fn start_server(&self) -> Result<(), DomainError> {
        let mut paused = self.paused.write().await;
        let mut stream = self.connect_or_start().await?;
        timeout(Duration::from_secs(2), async {
            Self::write_request(&mut stream, "host:version").await?;
            Self::read_length_prefixed_string(&mut stream).await
        })
        .await
        .map_err(|_| DomainError::AdbConnectionFailed("验证 ADB 服务超时".into()))??;
        *paused = false;
        Ok(())
    }

    pub(crate) async fn stop_server(&self) -> Result<(), DomainError> {
        let mut paused = self.paused.write().await;
        timeout(Duration::from_secs(3), self.kill_server())
            .await
            .map_err(|_| DomainError::AdbConnectionFailed("停止 ADB 服务超时".into()))??;
        *paused = true;
        Ok(())
    }

    async fn open_socket(&self) -> std::io::Result<TcpStream> {
        timeout(Duration::from_secs(2), TcpStream::connect(self.server_addr))
            .await
            .map_err(|_| ErrorKind::TimedOut)?
    }

    async fn kill_server(&self) -> Result<(), DomainError> {
        // 与 adb kill-server 相同，直接请求已运行的服务，绝不为停止而启动它。
        let mut stream = match self.open_socket().await {
            Ok(stream) => stream,
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => return Ok(()),
            Err(error) => return Err(DomainError::AdbConnectionFailed(error.to_string())),
        };
        Self::write_request(&mut stream, "host:kill").await?;
        // 收到 OKAY 后等待服务端关闭连接，防止重启时连到仍在退出的旧服务。
        match stream.read(&mut [0]).await {
            Ok(0) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(DomainError::AdbConnectionFailed(error.to_string())),
            Ok(_) => Err(DomainError::ParseError("ADB 停止响应异常".into())),
        }
    }

    async fn connect_or_start(&self) -> Result<TcpStream, DomainError> {
        if let Ok(stream) = self.open_socket().await {
            return Ok(stream);
        }
        let mut cmd = Command::new("adb");
        cmd.arg("-P")
            .arg(self.server_addr.port().to_string())
            .arg("start-server")
            .kill_on_drop(true);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        let output = timeout(Duration::from_secs(8), cmd.output())
            .await
            .map_err(|_| DomainError::AdbConnectionFailed("启动 ADB 服务超时".into()))?
            .map_err(|e| DomainError::AdbConnectionFailed(format!("无法运行 adb: {e}")))?;
        if !output.status.success() {
            return Err(DomainError::AdbConnectionFailed(format!(
                "adb start-server 失败 ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        self.open_socket().await.map_err(|e| {
            DomainError::AdbConnectionFailed(format!(
                "连接 ADB 服务 ({}) 失败: {e}",
                self.server_addr
            ))
        })
    }
}

fn paused_error() -> DomainError {
    DomainError::AdbConnectionFailed("ADB 已停止，请在设置中启动 ADB 服务".into())
}
