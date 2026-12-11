//! The container test tier's SFTP server: a digest-pinned OpenSSH container
//! (`linuxserver/openssh-server`, Alpine, OpenSSH 10.3, multi-arch) driven
//! through the `docker` CLI.
//!
//! Each [`SftpServer`] is its own container on a random loopback port and is
//! removed on drop. One password account, [`USER`] / [`PASSWORD`], owns the
//! directory [`UPLOAD_DIR`]. There is no chroot: SFTP paths are container
//! paths.
//!
//! Without Docker, [`SftpServer::start`] prints a loud notice and returns
//! `None` so the test can skip, unless `CI` is set: then it panics, because a
//! CI run must not pass by skipping (docs/spec/delivery.md).
//!
//! Shared by the engine and CLI container tests (`#[path]` include).

#![allow(dead_code)]

use std::io::Read;
use std::net::TcpStream;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// `lscr.io/linuxserver/openssh-server`, pinned by its image index digest
/// (linux/amd64 and linux/arm64). An amd64-only image does not do: OpenSSH's
/// seccomp sandbox fails under emulation on arm64 hosts.
pub const IMAGE: &str = "lscr.io/linuxserver/openssh-server@sha256:ae9a29b4d2cc60991396f770ada9b63bff70dbbdc270975db8abf0d319109dcf";
pub const USER: &str = "tester";
pub const PASSWORD: &str = "container-only-password";
/// The account's writable directory.
pub const UPLOAD_DIR: &str = "/upload";
const HOST_KEY: &str = "/config/ssh_host_keys/ssh_host_ed25519_key.pub";
const SSHD_CONFIG: &str = "/config/sshd/sshd_config";
const SSHD_PID: &str = "/config/sshd.pid";

pub struct SftpServer {
    container: String,
    port: u16,
}

impl SftpServer {
    /// Starts a fresh server and waits until it speaks SSH. `None` (after a
    /// notice on stderr) when Docker is unavailable outside CI.
    pub fn start() -> Option<Self> {
        if !docker_available() {
            if std::env::var_os("CI").is_some() {
                panic!("container tests need Docker, and CI must not skip them");
            }
            // Straight to the process's stderr: the test harness captures
            // `eprintln!`, and a skip must not pass unnoticed.
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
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
            "127.0.0.1::2222",
            "--env",
            &format!("USER_NAME={USER}"),
            "--env",
            &format!("USER_PASSWORD={PASSWORD}"),
            "--env",
            "PASSWORD_ACCESS=true",
            "--env",
            "PUID=1000",
            "--env",
            "PGID=1000",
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
        server.exec(&["install", "-d", "-o", USER, UPLOAD_DIR]);
        Some(server)
    }

    pub fn host(&self) -> &'static str {
        "127.0.0.1"
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The server's ed25519 host key fingerprint, `SHA256:<base64>`.
    pub fn fingerprint(&self) -> String {
        let out = self.exec(&["ssh-keygen", "-l", "-f", HOST_KEY]);
        out.split_whitespace()
            .nth(1)
            .expect("ssh-keygen prints a fingerprint")
            .to_owned()
    }

    /// The server's ed25519 host key fingerprint in the legacy MD5 form,
    /// `MD5:aa:bb:...`.
    pub fn md5_fingerprint(&self) -> String {
        let out = self.exec(&["ssh-keygen", "-l", "-E", "md5", "-f", HOST_KEY]);
        out.split_whitespace()
            .nth(1)
            .expect("ssh-keygen prints a fingerprint")
            .to_owned()
    }

    /// Generates a key pair with the server's `ssh-keygen` (the extra
    /// `args`, e.g. `-t ed25519 -N secret`) and returns the private key file's
    /// text and the public key line. The key is not yet authorised.
    pub fn keygen(&self, args: &[&str]) -> (String, String) {
        self.exec(&["rm", "-f", "/tmp/key", "/tmp/key.pub"]);
        let mut full = vec!["ssh-keygen", "-q", "-f", "/tmp/key", "-C", "test-key"];
        full.extend_from_slice(args);
        self.exec(&full);
        (
            self.exec(&["cat", "/tmp/key"]),
            self.exec(&["cat", "/tmp/key.pub"]),
        )
    }

    /// Adds a public key line to the account's `authorized_keys`.
    pub fn authorize_key(&self, public_key: &str) {
        let line = public_key.trim();
        assert!(!line.contains('\''), "a plain public key line");
        self.exec(&[
            "sh",
            "-c",
            &format!(
                "mkdir -p /config/.ssh && echo '{line}' >> /config/.ssh/authorized_keys && \
                 chown -R {USER} /config/.ssh && chmod 700 /config/.ssh && \
                 chmod 600 /config/.ssh/authorized_keys"
            ),
        ]);
    }

    /// Restarts the SFTP subsystem as `internal-sftp <flags>` (see
    /// `sftp-server(8)`: `-P` denies requests and stops advertising denied
    /// extensions, `-u` sets the umask). Takes effect for new connections.
    pub fn set_sftp_flags(&self, flags: &str) {
        self.exec(&[
            "sh",
            "-c",
            &format!(
                "sed -i 's|^Subsystem.*|Subsystem sftp internal-sftp {flags}|' \
                 /config/sshd/sshd_config && kill -HUP $(cat /config/sshd.pid)"
            ),
        ]);
        std::thread::sleep(Duration::from_millis(300));
        self.wait_until_ready();
    }

    /// A `[sftp]` table for this server, pinned to its host key.
    pub fn sftp_toml(&self, remote_root: &str) -> String {
        format!(
            "[sftp]\nhost = \"{}\"\nport = {}\nusername = \"{USER}\"\n\
             host_key_fingerprint = \"{}\"\nremote_root = \"{remote_root}\"\n",
            self.host(),
            self.port,
            self.fingerprint()
        )
    }

    /// Lower-case hex SHA-256 of a file, computed by the server.
    pub fn sha256(&self, sftp_path: &str) -> String {
        let out = self.exec(&["sha256sum", &self.local(sftp_path)]);
        out.split_whitespace().next().unwrap().to_owned()
    }

    /// Whether a path exists on the server.
    pub fn exists(&self, sftp_path: &str) -> bool {
        docker(&[
            "exec",
            &self.container,
            "test",
            "-e",
            &self.local(sftp_path),
        ])
        .status
        .success()
    }

    /// The content of a file on the server.
    pub fn read(&self, sftp_path: &str) -> Vec<u8> {
        let output = docker(&["exec", &self.container, "cat", &self.local(sftp_path)]);
        assert!(output.status.success(), "cannot read {sftp_path}");
        output.stdout
    }

    /// Every regular file under an SFTP directory, as SFTP paths, sorted.
    pub fn files_under(&self, sftp_dir: &str) -> Vec<String> {
        let out = self.exec(&["find", &self.local(sftp_dir), "-type", "f"]);
        let mut files: Vec<String> = out.lines().map(str::to_owned).collect();
        files.sort();
        files
    }

    /// Runs a command in the container and returns its stdout.
    pub fn exec(&self, args: &[&str]) -> String {
        let mut full = vec!["exec", self.container.as_str()];
        full.extend_from_slice(args);
        let output = docker(&full);
        assert!(
            output.status.success(),
            "docker exec {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Puts `options` (sshd_config lines such as `KexAlgorithms
    /// curve25519-sha256`) at the top of the server's configuration, where
    /// they win over later lines, and reloads sshd. Existing connections are
    /// unaffected; new ones see the options.
    pub fn configure_sshd(&self, options: &[&str]) {
        for option in options.iter().rev() {
            self.exec(&["sed", "-i", &format!("1i {option}"), SSHD_CONFIG]);
        }
        // sshd re-executes itself with the new configuration on SIGHUP.
        self.exec(&["sh", "-c", &format!("kill -HUP \"$(cat {SSHD_PID})\"")]);
        std::thread::sleep(Duration::from_millis(500));
        self.wait_until_ready();
    }

    fn local(&self, sftp_path: &str) -> String {
        sftp_path.to_owned()
    }

    fn mapped_port(&self) -> u16 {
        let out = String::from_utf8(docker(&["port", &self.container, "2222/tcp"]).stdout).unwrap();
        out.lines()
            .find_map(|line| line.rsplit(':').next()?.trim().parse().ok())
            .unwrap_or_else(|| panic!("no mapped port in {out:?}"))
    }

    /// Waits for the SSH banner and the generated host keys.
    fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if self.banner_received() && self.host_key_present() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the SFTP container did not start"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn banner_received(&self) -> bool {
        let Ok(mut stream) = TcpStream::connect((self.host(), self.port)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 8];
        stream.read_exact(&mut buf).is_ok() && buf.starts_with(b"SSH-2.0")
    }

    fn host_key_present(&self) -> bool {
        docker(&["exec", &self.container, "test", "-s", HOST_KEY])
            .status
            .success()
    }
}

impl Drop for SftpServer {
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
