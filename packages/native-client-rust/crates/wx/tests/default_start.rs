//! The packaged CLI serves the chat UI without a separate web process.

use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Output, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    root: wechat_platform::PrivateTempDir,
    executable: PathBuf,
    address: String,
    client: Client,
}

impl Fixture {
    fn new() -> Self {
        let root = wechat_platform::private_tempdir("wx-start-ui-").unwrap();
        let executable = root
            .path()
            .join(if cfg!(windows) { "wx.exe" } else { "wx" });
        fs::copy(env!("CARGO_BIN_EXE_wx"), &executable).unwrap();
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = socket.local_addr().unwrap().to_string();
        fs::write(
            root.path().join("server.toml"),
            format!("schemaVersion = 1\ndataDir = \"data\"\nlisten = \"{address}\"\n"),
        )
        .unwrap();
        Self {
            root,
            executable,
            address,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
        }
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_DATA_HOME", self.root.path().join("local-data"))
            .env(
                "AGENT_WECHAT_SERVER_CONFIG",
                self.root.path().join("server.toml"),
            )
            .env_remove("WX_UI_DIR")
            .env_remove("AGENT_WECHAT_CONFIG")
            .env_remove("AGENT_WECHAT_DATA_DIR")
            .env_remove("AGENT_WECHAT_TOKEN")
            .env_remove("AGENT_WECHAT_TOKEN_FILE")
            .env_remove("AGENT_WECHAT_URL")
            .env_remove("AGENT_WECHAT_SERVER")
            .env_remove("AGENT_WECHAT_ACCOUNT")
            .stdin(Stdio::null());
        command
    }

    fn bundle(&self, next_to_executable: bool) -> PathBuf {
        let bundle = if next_to_executable {
            self.root.path().join("wechat-ui")
        } else {
            wechat_platform::private_dir(&self.data()).unwrap();
            self.data().join("ui")
        };
        fs::create_dir_all(bundle.join("assets")).unwrap();
        fs::write(
            bundle.join("index.html"),
            "<!doctype html><html>synthetic chat UI</html>",
        )
        .unwrap();
        fs::write(bundle.join("assets/app-a1b2.js"), "console.log('ui')").unwrap();
        fs::write(bundle.join("assets/app-a1b2.css"), "body{margin:0}").unwrap();
        bundle
    }

    fn token(&self) -> String {
        fs::read_to_string(self.data().join("api-token"))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    fn manage(&self, args: &[&str]) -> Output {
        // A detached Windows child can retain inherited pipe handles after its parent exits.
        let stdout = tempfile::tempfile().unwrap();
        let stderr = tempfile::tempfile().unwrap();
        let mut command = self.command();
        command
            .args(args)
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap());
        let status = command.status().unwrap();
        use std::io::{Read, Seek};
        let read = |mut file: fs::File| {
            file.rewind().unwrap();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            bytes
        };
        Output {
            status,
            stdout: read(stdout),
            stderr: read(stderr),
        }
    }

    async fn ready(&self, child: &mut Child) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "daemon exited before readiness ({status}): {}",
                    fs::read_to_string(self.root.path().join("foreground.log")).unwrap()
                );
            }
            if let Ok(token) = fs::read_to_string(self.data().join("api-token")) {
                if let Ok(response) = self
                    .client
                    .get(self.url("/v1/status"))
                    .bearer_auth(token.trim())
                    .send()
                    .await
                {
                    if response.status().is_success() {
                        let status: Value = response.json().await.unwrap();
                        assert_eq!(status["pid"], child.id());
                        return status;
                    }
                }
            }
            assert!(Instant::now() < deadline, "daemon readiness timed out");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn check_ui_and_auth(&self) {
        for path in ["/ui", "/ui/"] {
            let response = self.client.get(self.url(path)).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()["content-type"],
                "text/html; charset=utf-8"
            );
            assert!(response.text().await.unwrap().contains("synthetic chat UI"));
        }
        for (path, content_type, body) in [
            (
                "/ui/assets/app-a1b2.js",
                "text/javascript; charset=utf-8",
                "console.log('ui')",
            ),
            (
                "/ui/assets/app-a1b2.css",
                "text/css; charset=utf-8",
                "body{margin:0}",
            ),
        ] {
            let response = self.client.get(self.url(path)).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-type"], content_type);
            assert_eq!(response.text().await.unwrap(), body);
        }
        let unauthenticated = self
            .client
            .get(self.url("/v1/accounts"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        let authenticated = self
            .client
            .get(self.url("/v1/accounts"))
            .bearer_auth(self.token())
            .send()
            .await
            .unwrap();
        assert_eq!(authenticated.status(), StatusCode::OK);
    }
}

struct Foreground(Child);

impl Foreground {
    async fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "daemon did not stop");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[tokio::test]
async fn no_command_and_serve_host_ui_on_the_authenticated_daemon_listener() {
    for (args, executable_bundle) in [
        (&[][..], true),
        (&["--json"][..], true),
        (&["--json", "serve"][..], false),
    ] {
        let fixture = Fixture::new();
        let bundle = fixture.bundle(executable_bundle);
        let log = fixture.root.path().join("foreground.log");
        let mut daemon = Foreground(
            fixture
                .command()
                .args(args)
                .stdout(Stdio::null())
                .stderr(fs::File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        let status = fixture.ready(&mut daemon.0).await;
        fixture.check_ui_and_auth().await;
        assert!(daemon.0.try_wait().unwrap().is_none());

        let log = fs::read_to_string(log).unwrap();
        if args.is_empty() {
            assert!(log.contains(&fixture.url("/ui/?auth=")));
            assert!(log.contains(&bundle.display().to_string()));
        } else {
            let ready: Value = log
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|record| record["state"] == "ready")
                .expect("missing JSON readiness record");
            assert_eq!(ready["listen"], fixture.address);
            assert_eq!(ready["ui"].as_str(), bundle.to_str());
        }
        fixture
            .client
            .post(fixture.url("/v1/daemon/shutdown"))
            .bearer_auth(fixture.token())
            .json(&status)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert!(daemon.wait().await.success());
    }
}

struct Managed<'a>(&'a Fixture);

impl Drop for Managed<'_> {
    fn drop(&mut self) {
        let _ = self.0.manage(&["daemon", "stop", "--timeout", "5"]);
    }
}

#[tokio::test]
async fn managed_daemon_start_also_serves_the_packaged_ui() {
    let fixture = Fixture::new();
    fixture.bundle(true);
    let _cleanup = Managed(&fixture);
    let started = fixture.manage(&["--json", "daemon", "start"]);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let status: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(status["state"], "ready");
    fixture.check_ui_and_auth().await;
    let stopped = fixture.manage(&["--json", "daemon", "stop", "--timeout", "10"]);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert!(!fixture.data().join("daemon/process.json").exists());
}

#[test]
fn help_version_and_client_commands_do_not_start_a_daemon() {
    let fixture = Fixture::new();
    for args in [
        &["--help"][..],
        &["--version"][..],
        &["--json", "version"][..],
    ] {
        let output = fixture.command().args(args).output().unwrap();
        assert!(output.status.success());
        assert!(!fixture.data().exists());
    }
    for args in [&["--json", "status"][..], &["not-a-command"][..]] {
        let output = fixture.command().args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(!fixture.data().exists());
    }
}
