use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn read_request(stream: &mut TcpStream) -> String {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await.unwrap();
    let length = usize::from_str_radix(std::str::from_utf8(&length).unwrap(), 16).unwrap();
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await.unwrap();
    String::from_utf8(bytes).unwrap()
}

#[tokio::test]
async fn fallback_uses_the_current_user_and_recognizes_updated_and_vendor_system_apps() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adb = AdbClient::new(listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let responses = [
            None,
            Some(""),
            Some("10\n"),
            Some("package:/data/app/base.apk=com.example.updated\npackage:/vendor/app/base.apk=com.example.vendor\npackage:/data/app/user.apk=com.example.user\n"),
            Some("package:com.example.updated\npackage:com.example.vendor\n"),
            Some(""),
        ];
        let mut commands = Vec::new();
        for response in responses {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                read_request(&mut stream).await,
                "host:transport:test-device"
            );
            stream.write_all(b"OKAY").await.unwrap();
            commands.push(read_request(&mut stream).await);
            match response {
                Some(output) => {
                    stream.write_all(b"OKAY").await.unwrap();
                    stream.write_all(output.as_bytes()).await.unwrap();
                }
                None => stream.write_all(b"FAIL0006denied").await.unwrap(),
            }
        }
        commands
    });

    let apps = adb
        .list_packages("test-device", AppFilterType::All)
        .await
        .unwrap();
    assert_eq!(apps.len(), 3);
    assert!(apps[0].is_system);
    assert!(apps[1].is_system);
    assert!(!apps[2].is_system);
    let commands = server.await.unwrap();
    assert_eq!(commands[0], "sync:");
    assert!(commands[1].starts_with("shell:rm -f "));
    assert_eq!(commands[2], "shell:am get-current-user");
    assert_eq!(commands[3], "shell:pm list packages --user 10 -f");
    assert_eq!(commands[4], "shell:pm list packages --user 10 -s");
    assert_eq!(commands[5], "shell:dumpsys package");
}

async fn read_sync_push(stream: &mut TcpStream) -> String {
    let mut tag = [0; 4];
    stream.read_exact(&mut tag).await.unwrap();
    assert_eq!(&tag, b"SEND");
    let mut length = [0; 4];
    stream.read_exact(&mut length).await.unwrap();
    let mut header = vec![0; u32::from_le_bytes(length) as usize];
    stream.read_exact(&mut header).await.unwrap();

    loop {
        stream.read_exact(&mut tag).await.unwrap();
        stream.read_exact(&mut length).await.unwrap();
        let size = u32::from_le_bytes(length) as usize;
        match &tag {
            b"DATA" => {
                let mut contents = vec![0; size];
                stream.read_exact(&mut contents).await.unwrap();
            }
            b"DONE" => break,
            other => panic!("unexpected sync tag: {other:?}"),
        }
    }
    stream.write_all(b"OKAY").await.unwrap();
    format!("sync:{}", String::from_utf8(header).unwrap())
}

async fn fake_install_adb(
    outputs: &[&str],
    connection_count: usize,
) -> (AdbClient, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adb = AdbClient::new(listener.local_addr().unwrap());
    let mut outputs = outputs
        .iter()
        .map(|output| output.to_string())
        .collect::<Vec<_>>()
        .into_iter();
    let server = tokio::spawn(async move {
        let mut commands = Vec::new();
        for _ in 0..connection_count {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                read_request(&mut stream).await,
                "host:transport:test-device"
            );
            stream.write_all(b"OKAY").await.unwrap();
            let service = read_request(&mut stream).await;
            stream.write_all(b"OKAY").await.unwrap();
            if service == "sync:" {
                commands.push(read_sync_push(&mut stream).await);
            } else {
                stream
                    .write_all(outputs.next().unwrap().as_bytes())
                    .await
                    .unwrap();
                commands.push(service);
            }
        }
        assert!(outputs.next().is_none());
        commands
    });
    (adb, server)
}

async fn run_fake_split_install(
    outputs: &[&str],
    connection_count: usize,
) -> (Result<(), DomainError>, Vec<String>) {
    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().join("base.apk");
    let split = directory.path().join("split_config.arm64_v8a.apk");
    std::fs::write(&base, b"base").unwrap();
    std::fs::write(&split, b"split").unwrap();
    let (adb, server) = fake_install_adb(outputs, connection_count).await;
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adb.install_apks("test-device", &[base, split]),
    )
    .await
    .unwrap();
    let commands = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    (result, commands)
}

#[tokio::test]
async fn split_install_pushes_writes_commits_and_cleans_remote_files() {
    let (result, commands) = run_fake_split_install(
        &[
            "Success: created install session [42]\n",
            "Success: wrote base\n",
            "Success: wrote split\n",
            "Success\n",
            "",
        ],
        7,
    )
    .await;

    result.unwrap();
    assert_eq!(commands[0], "shell:pm install-create -r -t");
    assert_eq!(
        commands[1],
        "sync:/data/local/tmp/ikaros_install_42_0.apk,33188"
    );
    assert_eq!(
        commands[2],
        "shell:pm install-write 42 'base.apk' '/data/local/tmp/ikaros_install_42_0.apk'"
    );
    assert_eq!(
        commands[4],
        "shell:pm install-write 42 'split_config.arm64_v8a.apk' '/data/local/tmp/ikaros_install_42_1.apk'"
    );
    assert_eq!(commands[5], "shell:pm install-commit 42");
    assert_eq!(
        commands[6],
        "shell:rm -f '/data/local/tmp/ikaros_install_42_0.apk' '/data/local/tmp/ikaros_install_42_1.apk'"
    );
}

#[tokio::test]
async fn failed_split_write_abandons_session_and_cleans_remote_files() {
    let (result, commands) = run_fake_split_install(
        &[
            "Success: created install session [42]\n",
            "Success: wrote base\n",
            "Failure [INSTALL_FAILED_INVALID_APK]\n",
            "Success\n",
            "",
        ],
        7,
    )
    .await;

    assert!(result
        .err()
        .unwrap()
        .to_string()
        .contains("INSTALL_FAILED_INVALID_APK"));
    assert_eq!(commands[5], "shell:pm install-abandon 42");
    assert_eq!(
        commands[6],
        "shell:rm -f '/data/local/tmp/ikaros_install_42_0.apk' '/data/local/tmp/ikaros_install_42_1.apk'"
    );
    assert!(!commands.iter().any(|command| command.contains("commit")));
}
