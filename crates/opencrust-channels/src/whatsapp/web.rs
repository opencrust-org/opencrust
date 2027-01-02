use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::traits::{ChannelLifecycle, ChannelSender, ChannelStatus};
use opencrust_common::{Message, MessageContent, Result};

use super::WhatsAppOnMessageFn;

/// Group filter closure for WhatsApp Web channels.
/// Argument: `is_mentioned` (always `false` - WhatsApp has no standard mention format).
/// Returns `true` if the message should be processed.
pub type WhatsAppWebGroupFilter = Arc<dyn Fn(bool) -> bool + Send + Sync>;

/// Shared sender handle that gets populated when the sidecar process starts.
type SharedStdinTx = Arc<tokio::sync::Mutex<Option<mpsc::Sender<String>>>>;

/// Lightweight send-only handle for WhatsApp Web.
pub struct WhatsAppWebSender {
    shared_stdin_tx: SharedStdinTx,
    name: String,
}

#[async_trait]
impl ChannelSender for WhatsAppWebSender {
    fn channel_type(&self) -> &str {
        "whatsapp-web"
    }

    fn channel_name(&self) -> &str {
        &self.name
    }

    async fn send_message(&self, message: &Message) -> Result<()> {
        let guard = self.shared_stdin_tx.lock().await;
        let tx = guard.as_ref().ok_or_else(|| {
            opencrust_common::Error::Channel("whatsapp-web sidecar not connected".into())
        })?;
        whatsapp_web_send_message(tx, message).await
    }
}

/// Sidecar-driven WhatsApp Web channel using Baileys (QR code pairing).
pub struct WhatsAppWebChannel {
    child: Option<Child>,
    stdin_tx: Option<mpsc::Sender<String>>,
    /// Shared sender handle exposed via `create_sender()`.
    shared_stdin_tx: SharedStdinTx,
    name: String,
    status: ChannelStatus,
    display: String,
    on_message: WhatsAppOnMessageFn,
    group_filter: WhatsAppWebGroupFilter,
    auth_dir: PathBuf,
    sidecar_dir: PathBuf,
}

impl WhatsAppWebChannel {
    pub fn new(on_message: WhatsAppOnMessageFn) -> Self {
        Self::with_group_filter(on_message, Arc::new(|_| true))
    }

    pub fn with_group_filter(
        on_message: WhatsAppOnMessageFn,
        group_filter: WhatsAppWebGroupFilter,
    ) -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config_dir = home.join(".opencrust");

        Self {
            child: None,
            stdin_tx: None,
            shared_stdin_tx: Arc::new(tokio::sync::Mutex::new(None)),
            name: "whatsapp-web".to_string(),
            status: ChannelStatus::Disconnected,
            display: "WhatsApp Web".to_string(),
            on_message,
            group_filter,
            auth_dir: config_dir.join("whatsapp-web-auth"),
            sidecar_dir: config_dir.join("sidecar").join("whatsapp-web"),
        }
    }

    /// Override the config key name for this channel instance.
    pub fn with_name(mut self, name: String) -> Self {
        self.name = name;
        self
    }

    // Embedded sidecar files - written to disk on first connect if not found elsewhere.
    const EMBEDDED_INDEX_MJS: &'static str =
        include_str!("../../../../sidecar/whatsapp-web/index.mjs");
    const EMBEDDED_PACKAGE_JSON: &'static str =
        include_str!("../../../../sidecar/whatsapp-web/package.json");
    const EMBEDDED_PACKAGE_LOCK: &'static str =
        include_str!("../../../../sidecar/whatsapp-web/package-lock.json");
    const INSTALL_MARKER: &'static str = ".opencrust-npm-ci-complete";

    fn embedded_files() -> [(&'static str, &'static str); 3] {
        [
            ("index.mjs", Self::EMBEDDED_INDEX_MJS),
            ("package.json", Self::EMBEDDED_PACKAGE_JSON),
            ("package-lock.json", Self::EMBEDDED_PACKAGE_LOCK),
        ]
    }

    fn managed_sidecar_dir(&self) -> PathBuf {
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        for (name, contents) in Self::embedded_files() {
            digest.update(name.as_bytes());
            digest.update(&[0]);
            digest.update(contents.as_bytes());
            digest.update(&[0]);
        }
        let mut key = String::with_capacity(64);
        for byte in digest.finish().as_ref() {
            write!(&mut key, "{byte:02x}").expect("writing to a String cannot fail");
        }
        // Never reuse or modify the legacy sidecar directory (or its node_modules).
        self.sidecar_dir
            .with_file_name("whatsapp-web-managed-v1")
            .join(key)
    }

    /// Prefer explicit bundled/developer layouts; otherwise use embedded assets.
    fn resolve_sidecar_dir(&self) -> Result<PathBuf> {
        Ok(self.sidecar_dir_for_exe(std::env::current_exe().ok().as_deref()))
    }

    fn sidecar_dir_for_exe(&self, exe: Option<&Path>) -> PathBuf {
        if let Some(parent) = exe.and_then(Path::parent) {
            let bundled = parent.join("sidecar").join("whatsapp-web");
            if bundled.join("index.mjs").is_file() && bundled.join("node_modules").is_dir() {
                return bundled;
            }
            // Also check repo layout (binary in target/debug or target/release)
            let repo_sidecar = parent
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join("sidecar").join("whatsapp-web"));
            if let Some(ref repo) = repo_sidecar
                && repo.join("index.mjs").is_file()
                && repo.join("node_modules").is_dir()
            {
                return repo.clone();
            }
        }
        self.managed_sidecar_dir()
    }

    fn managed_install_complete(dir: &Path) -> bool {
        dir.join("node_modules").is_dir()
            && std::fs::read_to_string(dir.join(Self::INSTALL_MARKER))
                .ok()
                .as_deref()
                == Some("complete\n")
            && Self::embedded_files().iter().all(|(name, contents)| {
                std::fs::read_to_string(dir.join(name)).ok().as_deref() == Some(*contents)
            })
    }

    fn npm_ci_command(dir: &Path) -> Command {
        let mut command = Command::new("npm");
        command.args(["ci", "--omit=dev"]).current_dir(dir);
        command
    }

    /// Only managed files may be reinstalled. Explicit layouts remain user-owned.
    async fn ensure_npm_install(&self, sidecar_dir: &Path) -> Result<()> {
        if sidecar_dir != self.managed_sidecar_dir() {
            return if sidecar_dir.join("node_modules").is_dir() {
                Ok(())
            } else {
                Err(opencrust_common::Error::Channel(format!(
                    "install dependencies for the user-owned whatsapp-web sidecar at {} before connecting",
                    sidecar_dir.display()
                )))
            };
        }

        std::fs::create_dir_all(sidecar_dir).map_err(|e| {
            opencrust_common::Error::Channel(format!("failed to create managed sidecar: {e}"))
        })?;
        // Serialize installs and refuse to launch while another install is in progress.
        let lock_path = sidecar_dir.join(".installing");
        let lock_file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| {
                opencrust_common::Error::Channel(format!(
                    "cannot open managed sidecar lock {}: {e}",
                    lock_path.display()
                ))
            })?;
        lock_file.try_lock().map_err(|e| {
            opencrust_common::Error::Channel(format!("managed sidecar install is busy: {e}"))
        })?;

        if Self::managed_install_complete(sidecar_dir) {
            return Ok(());
        }

        let marker = sidecar_dir.join(Self::INSTALL_MARKER);
        if marker.exists() {
            std::fs::remove_file(&marker).map_err(|e| {
                opencrust_common::Error::Channel(format!("failed to invalidate npm install: {e}"))
            })?;
        }
        for (name, contents) in Self::embedded_files() {
            std::fs::write(sidecar_dir.join(name), contents).map_err(|e| {
                opencrust_common::Error::Channel(format!("failed to write {name}: {e}"))
            })?;
        }

        info!("whatsapp-web: running npm ci --omit=dev (managed setup)...");
        let status = Self::npm_ci_command(sidecar_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .status()
            .await
            .map_err(|e| {
                opencrust_common::Error::Channel(format!(
                    "failed to run npm ci: {e} (is Node.js installed?)"
                ))
            })?;

        if !status.success() || !sidecar_dir.join("node_modules").is_dir() {
            return Err(opencrust_common::Error::Channel(
                "npm ci failed for whatsapp-web sidecar".into(),
            ));
        }

        // A failed/interrupted install may leave node_modules, but never this marker.
        std::fs::write(marker, "complete\n").map_err(|e| {
            opencrust_common::Error::Channel(format!("failed to mark npm install complete: {e}"))
        })?;
        info!("whatsapp-web: npm ci completed");
        Ok(())
    }
}

#[async_trait]
impl ChannelLifecycle for WhatsAppWebChannel {
    fn display_name(&self) -> &str {
        &self.display
    }

    fn create_sender(&self) -> Box<dyn ChannelSender> {
        Box::new(WhatsAppWebSender {
            shared_stdin_tx: Arc::clone(&self.shared_stdin_tx),
            name: self.name.clone(),
        })
    }

    async fn connect(&mut self) -> Result<()> {
        self.status = ChannelStatus::Connecting;

        let sidecar_dir = self.resolve_sidecar_dir()?;
        self.ensure_npm_install(&sidecar_dir).await?;

        // Create auth directory if needed
        if !self.auth_dir.exists() {
            std::fs::create_dir_all(&self.auth_dir).map_err(|e| {
                opencrust_common::Error::Channel(format!(
                    "failed to create auth dir {}: {e}",
                    self.auth_dir.display()
                ))
            })?;
        }

        let mut child = Command::new("node")
            .arg("index.mjs")
            .current_dir(&sidecar_dir)
            .env("WHATSAPP_AUTH_DIR", &self.auth_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit()) // QR art and errors go to terminal
            .spawn()
            .map_err(|e| {
                opencrust_common::Error::Channel(format!(
                    "failed to spawn whatsapp-web sidecar: {e} (is Node.js installed?)"
                ))
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| opencrust_common::Error::Channel("no stdout from sidecar".into()))?;

        let child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| opencrust_common::Error::Channel("no stdin to sidecar".into()))?;

        self.child = Some(child);

        // Writer task: forward commands from channel to sidecar stdin
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(64);
        self.stdin_tx = Some(stdin_tx.clone());

        // Populate shared sender handle for create_sender() consumers
        {
            let mut shared = self.shared_stdin_tx.lock().await;
            *shared = Some(stdin_tx.clone());
        }

        tokio::spawn(async move {
            let mut writer = child_stdin;
            while let Some(line) = stdin_rx.recv().await {
                let data = format!("{line}\n");
                if writer.write_all(data.as_bytes()).await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        });

        // Reader task: parse events from sidecar stdout
        let on_message = Arc::clone(&self.on_message);
        let group_filter = Arc::clone(&self.group_filter);
        let reply_tx = stdin_tx;

        tokio::spawn(async move {
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();

            while let Ok(Some(line)) = lines.next_line().await {
                let event: serde_json::Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                let event_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");

                match event_type {
                    "qr" => {
                        info!("whatsapp-web: QR code generated, waiting for scan...");
                    }
                    "ready" => {
                        info!("whatsapp-web: connected and ready");
                    }
                    "message" => {
                        let from = event
                            .get("from")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = event
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let text = event
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let is_group = event
                            .get("isGroup")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        // For group messages, reply to the group JID, not the participant
                        let reply_to = if is_group {
                            event
                                .get("groupJid")
                                .and_then(|v| v.as_str())
                                .unwrap_or(&from)
                                .to_string()
                        } else {
                            from.clone()
                        };

                        if from.is_empty() || text.is_empty() {
                            continue;
                        }

                        // Apply group filter (no mention detection for WhatsApp)
                        if is_group && !group_filter(false) {
                            continue;
                        }

                        let reply_tx = reply_tx.clone();
                        let on_message = Arc::clone(&on_message);

                        tokio::spawn(async move {
                            // WhatsApp Web sidecar does not yet emit file events.
                            match (on_message)(from.clone(), name, text, is_group, None, None).await
                            {
                                Ok(response) => {
                                    let cmd = serde_json::json!({
                                        "type": "send",
                                        "to": reply_to,
                                        "text": response.text(),
                                    });
                                    let _ = reply_tx
                                        .send(serde_json::to_string(&cmd).unwrap_or_default())
                                        .await;
                                }
                                Err(e) => {
                                    if e != "__blocked__" {
                                        warn!("whatsapp-web: message handler error: {e}");
                                    }
                                }
                            }
                        });
                    }
                    "disconnected" => {
                        let reason = event
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown");
                        warn!("whatsapp-web: disconnected ({reason})");
                    }
                    "pong" => {}
                    _ => {}
                }
            }
            info!("whatsapp-web: sidecar stdout closed");
        });

        self.status = ChannelStatus::Connected;
        info!("whatsapp-web channel started");
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        // Drop stdin sender - sidecar detects stdin close and exits gracefully
        self.stdin_tx.take();

        // Clear shared sender handle so pending senders get an error
        {
            let mut shared = self.shared_stdin_tx.lock().await;
            *shared = None;
        }

        if let Some(mut child) = self.child.take() {
            // Wait with timeout, then force kill
            match tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    warn!("whatsapp-web: sidecar did not exit in time, killing");
                    child.kill().await.ok();
                }
            }
        }

        self.status = ChannelStatus::Disconnected;
        info!("whatsapp-web channel disconnected");
        Ok(())
    }

    fn status(&self) -> ChannelStatus {
        self.status.clone()
    }
}

#[async_trait]
impl ChannelSender for WhatsAppWebChannel {
    fn channel_type(&self) -> &str {
        "whatsapp-web"
    }

    fn channel_name(&self) -> &str {
        &self.name
    }

    async fn send_message(&self, message: &Message) -> Result<()> {
        let tx = self.stdin_tx.as_ref().ok_or_else(|| {
            opencrust_common::Error::Channel("whatsapp-web sidecar not connected".into())
        })?;
        whatsapp_web_send_message(tx, message).await
    }
}

/// Shared send logic used by both `WhatsAppWebChannel` and `WhatsAppWebSender`.
async fn whatsapp_web_send_message(tx: &mpsc::Sender<String>, message: &Message) -> Result<()> {
    let to = message
        .metadata
        .get("whatsapp_from")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            opencrust_common::Error::Channel("missing whatsapp_from in metadata".into())
        })?;

    let text = match &message.content {
        MessageContent::Text(t) => t.clone(),
        _ => {
            return Err(opencrust_common::Error::Channel(
                "only text messages are supported for whatsapp-web send".into(),
            ));
        }
    };

    let cmd = serde_json::json!({
        "type": "send",
        "to": to,
        "text": text,
    });

    tx.send(serde_json::to_string(&cmd).unwrap_or_default())
        .await
        .map_err(|e| opencrust_common::Error::Channel(format!("failed to send to sidecar: {e}")))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("opencrust-wa-{}-{nonce}-{id}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn channel(&self) -> WhatsAppWebChannel {
            let on_msg: WhatsAppOnMessageFn = Arc::new(|_, _, _, _, _, _| {
                Box::pin(async { Ok(crate::traits::ChannelResponse::Text("test".into())) })
            });
            let mut channel = WhatsAppWebChannel::new(on_msg);
            channel.sidecar_dir = self.0.join("sidecar/whatsapp-web");
            channel.auth_dir = self.0.join("whatsapp-web-auth");
            channel
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn managed_runtime_ignores_legacy_sidecar_and_preserves_auth() {
        let fixture = Fixture::new();
        let channel = fixture.channel();
        std::fs::create_dir_all(channel.sidecar_dir.join("node_modules")).unwrap();
        std::fs::write(channel.sidecar_dir.join("index.mjs"), "legacy").unwrap();
        std::fs::create_dir(&channel.auth_dir).unwrap();
        let auth = channel.auth_dir.join("fixture.json");
        std::fs::write(&auth, "fixture auth").unwrap();
        let managed = channel.sidecar_dir_for_exe(None);
        assert_eq!(managed, channel.managed_sidecar_dir());
        assert_ne!(managed, channel.sidecar_dir);
        assert_eq!(managed.file_name().unwrap().len(), 64);
        assert_eq!(
            std::fs::read_to_string(channel.sidecar_dir.join("index.mjs")).unwrap(),
            "legacy"
        );
        assert_eq!(std::fs::read_to_string(auth).unwrap(), "fixture auth");
    }

    #[test]
    fn installed_bundled_and_developer_layouts_are_preserved() {
        let fixture = Fixture::new();
        let channel = fixture.channel();
        for (exe, sidecar) in [
            (
                fixture.0.join("bin/opencrust"),
                fixture.0.join("bin/sidecar/whatsapp-web"),
            ),
            (
                fixture.0.join("repo/target/debug/opencrust"),
                fixture.0.join("repo/sidecar/whatsapp-web"),
            ),
        ] {
            std::fs::create_dir_all(&sidecar).unwrap();
            std::fs::write(sidecar.join("index.mjs"), "user-owned").unwrap();
            assert_eq!(
                channel.sidecar_dir_for_exe(Some(&exe)),
                channel.managed_sidecar_dir()
            );
            std::fs::create_dir(sidecar.join("node_modules")).unwrap();
            assert_eq!(channel.sidecar_dir_for_exe(Some(&exe)), sidecar);
            assert_eq!(
                std::fs::read_to_string(sidecar.join("index.mjs")).unwrap(),
                "user-owned"
            );
        }
    }

    #[test]
    fn managed_runtime_requires_success_marker_and_matching_assets() {
        let fixture = Fixture::new();
        let dir = fixture.channel().managed_sidecar_dir();
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        for (name, contents) in WhatsAppWebChannel::embedded_files() {
            std::fs::write(dir.join(name), contents).unwrap();
        }
        assert!(!WhatsAppWebChannel::managed_install_complete(&dir));
        let marker = dir.join(WhatsAppWebChannel::INSTALL_MARKER);
        std::fs::write(&marker, "comp").unwrap();
        assert!(!WhatsAppWebChannel::managed_install_complete(&dir));
        std::fs::write(marker, "complete\n").unwrap();
        assert!(WhatsAppWebChannel::managed_install_complete(&dir));
        std::fs::write(dir.join("package-lock.json"), "stale").unwrap();
        assert!(!WhatsAppWebChannel::managed_install_complete(&dir));
    }

    #[test]
    fn embedded_lock_matches_manifest_and_ci_command_is_pinned() {
        let manifest: serde_json::Value =
            serde_json::from_str(WhatsAppWebChannel::EMBEDDED_PACKAGE_JSON).unwrap();
        let lock: serde_json::Value =
            serde_json::from_str(WhatsAppWebChannel::EMBEDDED_PACKAGE_LOCK).unwrap();
        assert_eq!(
            manifest["dependencies"],
            lock["packages"][""]["dependencies"]
        );
        assert_eq!(lock["lockfileVersion"], 3);
        let command = WhatsAppWebChannel::npm_ci_command(Path::new("fixture"));
        let command = command.as_std();
        assert_eq!(command.get_program(), "npm");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["ci", "--omit=dev"]);
        assert_eq!(command.get_current_dir(), Some(Path::new("fixture")));
    }

    #[tokio::test]
    async fn busy_managed_install_and_uninstalled_user_layout_do_not_run_npm() {
        let fixture = Fixture::new();
        let channel = fixture.channel();
        let managed = channel.managed_sidecar_dir();
        std::fs::create_dir_all(&managed).unwrap();
        let lock = std::fs::File::create(managed.join(".installing")).unwrap();
        lock.try_lock().unwrap();
        assert!(channel.ensure_npm_install(&managed).await.is_err());
        assert!(!managed.join("package.json").exists());
        assert!(!managed.join(WhatsAppWebChannel::INSTALL_MARKER).exists());
        let user_dir = fixture.0.join("user-owned");
        std::fs::create_dir(&user_dir).unwrap();
        std::fs::write(user_dir.join("package.json"), "user fixture").unwrap();
        assert!(channel.ensure_npm_install(&user_dir).await.is_err());
        assert_eq!(
            std::fs::read_to_string(user_dir.join("package.json")).unwrap(),
            "user fixture"
        );
        std::fs::create_dir(user_dir.join("node_modules")).unwrap();
        channel.ensure_npm_install(&user_dir).await.unwrap();
    }

    #[test]
    fn channel_type_is_whatsapp_web() {
        let on_msg: WhatsAppOnMessageFn =
            Arc::new(|_from, _user, _text, _is_group, _file, _delta_tx| {
                Box::pin(async { Ok(crate::traits::ChannelResponse::Text("test".to_string())) })
            });
        let channel = WhatsAppWebChannel::new(on_msg);
        assert_eq!(channel.channel_type(), "whatsapp-web");
        assert_eq!(channel.display_name(), "WhatsApp Web");
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }

    #[test]
    fn whatsapp_web_group_filter_blocks() {
        let filter: WhatsAppWebGroupFilter = Arc::new(|_mentioned| false);
        assert!(!filter(false));
    }

    #[test]
    fn sidecar_event_is_group_parsing() {
        let event: serde_json::Value = serde_json::json!({
            "type": "message",
            "from": "1234@s.whatsapp.net",
            "name": "Test",
            "text": "hello",
            "isGroup": true,
            "groupJid": "group@g.us",
        });
        let is_group = event
            .get("isGroup")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(is_group);
        let group_jid = event.get("groupJid").and_then(|v| v.as_str()).unwrap_or("");
        assert_eq!(group_jid, "group@g.us");
    }
}
