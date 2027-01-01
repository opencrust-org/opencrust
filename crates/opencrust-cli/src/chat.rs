use anyhow::{Context, Result};
use colored::Colorize;
use reqwest::Client;
use std::io::{self, BufRead, Write};
use url::{Host, Url};

use crate::banner;

struct ChatSession {
    client: Client,
    base_url: String,
    api_key: Option<String>,
    agent_id: Option<String>,
    session_id: Option<String>,
}

impl ChatSession {
    fn new(base_url: String, agent_id: Option<String>, api_key: Option<String>) -> Self {
        Self {
            client: Client::new(),
            base_url,
            api_key,
            agent_id,
            session_id: None,
        }
    }

    /// Attach the gateway key, if one is configured.
    fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }

    async fn create_session(&mut self) -> Result<()> {
        let body = serde_json::json!({ "agent_id": self.agent_id });
        let resp = self
            .authed(self.client.post(format!("{}/api/sessions", self.base_url)))
            .json(&body)
            .send()
            .await
            .context("failed to connect to gateway — is `opencrust start` running?")?;

        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!(
                "gateway requires an API key - set OPENCRUST_GATEWAY_API_KEY or gateway.api_key in config.yml"
            );
        }
        if !resp.status().is_success() {
            anyhow::bail!("gateway returned {}", resp.status());
        }

        let json: serde_json::Value = resp.json().await.context("invalid session response")?;
        self.session_id = json["session_id"].as_str().map(str::to_string);
        Ok(())
    }

    async fn send(&self, text: &str) -> Result<String> {
        let session_id = self.session_id.as_deref().context("no active session")?;
        let resp = self
            .authed(self.client.post(format!(
                "{}/api/sessions/{}/messages",
                self.base_url, session_id
            )))
            .json(&serde_json::json!({ "content": text }))
            .send()
            .await
            .context("failed to send message")?;

        if !resp.status().is_success() {
            anyhow::bail!("gateway returned {}", resp.status());
        }

        let json: serde_json::Value = resp.json().await.context("invalid message response")?;
        Ok(json["content"].as_str().unwrap_or("").to_string())
    }
}

/// Refuse to put the gateway key on the wire in cleartext.
///
/// `--url` can point anywhere, and the key rides on every request as a Bearer
/// header. Over `https://` that is fine. Over `http://` it is only sent to this
/// machine; a remote gateway must be reached over `https://` or through an SSH
/// tunnel to a local port.
fn check_key_transport(url: &Url) -> Result<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if targets_this_machine(url) => Ok(()),
        "http" => anyhow::bail!(
            "refusing to send the gateway API key to {} over unencrypted http:// - \
             use an https:// URL, or an SSH tunnel (ssh -L 3888:127.0.0.1:3888 <host>) \
             and --url http://127.0.0.1:3888",
            url.host_str().unwrap_or("<no host>")
        ),
        other => {
            anyhow::bail!("unsupported gateway URL scheme '{other}' - use http:// or https://")
        }
    }
}

/// True when connecting to `url` cannot leave this machine: a loopback address,
/// `localhost`, or an unspecified address (0.0.0.0 / ::), which the OS routes
/// to the local host.
fn targets_this_machine(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        // `Url` lowercases domains for http(s), so a plain comparison suffices.
        Some(Host::Domain(domain)) => domain == "localhost",
        None => false,
    }
}

pub async fn run(
    base_url: String,
    agent_id: Option<String>,
    api_key: Option<String>,
) -> Result<()> {
    let parsed =
        Url::parse(&base_url).with_context(|| format!("invalid gateway URL '{base_url}'"))?;
    if api_key.is_some() {
        check_key_transport(&parsed)?;
    }
    // Drop any trailing slash so the request paths below don't become `//api/...`.
    let base_url = base_url.trim_end_matches('/').to_string();

    let mut session = ChatSession::new(base_url.clone(), agent_id.clone(), api_key);

    banner::print_chat_banner(&base_url, agent_id.as_deref());

    session
        .create_session()
        .await
        .context("could not start chat session")?;

    let stdin = io::stdin();
    loop {
        print!("{} ", "you ›".cyan().bold());
        io::stdout().flush()?;

        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break, // EOF (Ctrl-D)
            Ok(_) => {}
            Err(e) => {
                eprintln!("read error: {e}");
                break;
            }
        }

        let text = line.trim();
        if text.is_empty() {
            continue;
        }

        match text {
            "/exit" | "/quit" => {
                println!("{}", "Goodbye!".dimmed());
                break;
            }
            "/help" => {
                println!("{}", "Commands:".bold());
                println!("  /exit, /quit     — end the session");
                println!("  /new             — start a fresh conversation");
                println!("  /agent <id>      — switch to a different agent");
                println!("  /clear           — clear the screen");
                println!("  /help            — show this message");
            }
            "/new" => {
                session.create_session().await?;
                println!("{}", "New session started.".dimmed());
            }
            "/clear" => {
                print!("\x1b[2J\x1b[1;1H");
                io::stdout().flush()?;
            }
            _ if text.starts_with("/agent ") => {
                let id = text[7..].trim().to_string();
                if id.is_empty() {
                    println!("{}", "Usage: /agent <agent-id>".yellow());
                } else {
                    session.agent_id = Some(id.clone());
                    session.create_session().await?;
                    println!("{}", format!("Switched to agent: {id}").dimmed());
                }
            }
            _ if text.starts_with('/') => {
                println!(
                    "{}",
                    format!("Unknown command: {text}  (type /help for help)").yellow()
                );
            }
            _ => match session.send(text).await {
                Ok(reply) => {
                    println!("{} {}", "bot ›".green().bold(), reply);
                    println!();
                }
                Err(e) => {
                    println!("{} {e}", "error ›".red().bold());
                }
            },
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(url: &str) -> Result<()> {
        check_key_transport(&Url::parse(url).unwrap())
    }

    #[test]
    fn key_is_sent_over_https_to_any_host() {
        assert!(check("https://gateway.example.com").is_ok());
        assert!(check("https://203.0.113.7:3888").is_ok());
    }

    #[test]
    fn key_is_sent_over_http_only_to_this_machine() {
        for url in [
            "http://127.0.0.1:3888",
            "http://127.8.9.10:3888",
            "http://localhost:3888",
            "http://LOCALHOST:3888",
            "http://[::1]:3888",
            "http://0.0.0.0:3888",
            "http://[::]:3888",
        ] {
            assert!(check(url).is_ok(), "{url} should be allowed");
        }
    }

    #[test]
    fn key_is_refused_over_http_to_other_hosts() {
        for url in [
            "http://192.168.1.20:3888",
            "http://gateway.example.com",
            "http://localhost.example.com:3888",
            "http://[::ffff:203.0.113.7]:3888",
        ] {
            let err = check(url).unwrap_err().to_string();
            assert!(err.contains("unencrypted"), "{url}: {err}");
        }
    }

    #[test]
    fn non_http_schemes_are_refused() {
        assert!(check("ws://127.0.0.1:3888").is_err());
        assert!(check("ftp://127.0.0.1").is_err());
    }
}
