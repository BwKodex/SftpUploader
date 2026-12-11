//! The container test tier's S3 server: a digest-pinned MinIO container
//! driven through the `docker` CLI.
//!
//! Each [`S3Server`] is its own container on a random loopback port and is
//! removed on drop. The root account [`ACCESS_KEY`] / [`SECRET_KEY`] is the
//! only account. Buckets and objects are set up with the MinIO client `mc`
//! inside the container, so the fixture does not share code with the S3
//! Source under test.
//!
//! Without Docker, [`S3Server::start`] prints a loud notice and returns
//! `None` so the test can skip, unless `CI` is set: then it panics, because a
//! CI run must not pass by skipping (docs/spec/delivery.md).
//!
//! Shared by the engine and CLI container tests (`#[path]` include).

#![allow(dead_code)]

use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// `bitnamilegacy/minio` (MinIO 2025.5.24 with `mc`), pinned by its image
/// index digest (linux/amd64 and linux/arm64). The upstream `minio/minio`
/// images are no longer published; this archive is frozen.
pub const IMAGE: &str =
    "bitnamilegacy/minio@sha256:451fe6858cb770cc9d0e77ba811ce287420f781c7c1b806a386f6896471a349c";
pub const ACCESS_KEY: &str = "container-access";
pub const SECRET_KEY: &str = "container-only-secret";
/// `mc`'s name for the server, set through `MC_HOST_<alias>`.
const MC_HOST: &str = "MC_HOST_local=http://container-access:container-only-secret@127.0.0.1:9000";

pub struct S3Server {
    container: String,
    port: u16,
}

impl S3Server {
    /// Starts a fresh server and waits until it answers. `None` (after a
    /// notice on stderr) when Docker is unavailable outside CI.
    pub fn start() -> Option<Self> {
        if !docker_available() {
            if std::env::var_os("CI").is_some() {
                panic!("container tests need Docker, and CI must not skip them");
            }
            let _ = std::io::stderr().write_all(
                b"\n=== NOTICE: Docker is not available; SKIPPING this container test. ===\n\
                  === Start Docker to run the container tier.                         ===\n",
            );
            return None;
        }
        let output = docker(&[
            "run",
            "--detach",
            "--rm",
            "--publish",
            "127.0.0.1::9000",
            "--env",
            &format!("MINIO_ROOT_USER={ACCESS_KEY}"),
            "--env",
            &format!("MINIO_ROOT_PASSWORD={SECRET_KEY}"),
            IMAGE,
        ]);
        assert!(
            output.status.success(),
            "docker run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let container = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        let mut server = Self { container, port: 0 };
        server.port = server.mapped_port();
        server.wait_until_ready();
        Some(server)
    }

    /// `http://127.0.0.1:<port>`.
    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// A `[[source]]` table of type `s3` for a bucket on this server.
    pub fn source_toml(&self, name: &str, bucket: &str, prefix: Option<&str>) -> String {
        let prefix = prefix
            .map(|p| format!("prefix = \"{p}\"\n"))
            .unwrap_or_default();
        format!(
            "[[source]]\nname = \"{name}\"\ntype = \"s3\"\nendpoint = \"{}\"\n\
             bucket = \"{bucket}\"\nregion = \"us-east-1\"\nforce_path_style = true\n{prefix}",
            self.endpoint()
        )
    }

    pub fn create_bucket(&self, bucket: &str) {
        self.mc(&["mb", &format!("local/{bucket}")], None);
    }

    /// Writes (or overwrites) an object.
    pub fn put(&self, bucket: &str, key: &str, bytes: &[u8]) {
        self.mc(&["pipe", &format!("local/{bucket}/{key}")], Some(bytes));
    }

    pub fn remove(&self, bucket: &str, key: &str) {
        self.mc(&["rm", &format!("local/{bucket}/{key}")], None);
    }

    /// Runs a shell script in the container (with `mc` set up); returns stdout.
    pub fn sh(&self, script: &str) -> String {
        let output = docker(&[
            "exec",
            "--env",
            MC_HOST,
            &self.container,
            "sh",
            "-c",
            script,
        ]);
        assert!(
            output.status.success(),
            "sh -c {script:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs `mc` in the container, optionally feeding stdin; returns stdout.
    pub fn mc(&self, args: &[&str], stdin: Option<&[u8]>) -> String {
        let mut command = Command::new("docker");
        command.args([
            "exec",
            "--interactive",
            "--env",
            MC_HOST,
            &self.container,
            "mc",
        ]);
        command.args(args);
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("the docker CLI runs");
        if let Some(bytes) = stdin {
            child.stdin.take().unwrap().write_all(bytes).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "mc {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn mapped_port(&self) -> u16 {
        let out = String::from_utf8(docker(&["port", &self.container, "9000/tcp"]).stdout).unwrap();
        out.lines()
            .find_map(|line| line.rsplit(':').next()?.trim().parse().ok())
            .unwrap_or_else(|| panic!("no mapped port in {out:?}"))
    }

    /// Waits until `mc` can list the (empty) server.
    fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let ready = docker(&[
                "exec",
                "--env",
                MC_HOST,
                &self.container,
                "mc",
                "ls",
                "local",
            ])
            .status
            .success();
            if ready {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the MinIO container did not start"
            );
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for S3Server {
    fn drop(&mut self) {
        let _ = docker(&["rm", "--force", &self.container]);
    }
}

fn docker(args: &[&str]) -> Output {
    Command::new("docker")
        .args(args)
        .output()
        .expect("the docker CLI runs")
}

fn docker_available() -> bool {
    Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output()
        .is_ok_and(|o| o.status.success())
}
