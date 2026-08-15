//! `shadow-ssh` — built-in SSH client (contract 030).
//!
//! Runs commands and moves files on remote hosts with **zero installation**
//! on the remote side (plain `exec` + stdin/stdout channels). Authentication
//! uses system keys (`~/.ssh/id_*`) or the SSH agent; passwords are never
//! persisted to disk or session logs (contract 030 boundary).
//!
//! Results flow through the normal tool-result budget and audit pipeline:
//! callers receive a [`RemoteOutcome`] whose `output` is subject to the same
//! budgets as any `tool_result`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use russh::ChannelMsg;
use russh::client::{self, Handle};
use russh::keys::key::PrivateKeyWithHashAlg;
use shadow_protocol::{Event, EventKind};
use tokio::io::AsyncWriteExt as _;

/// SSH transport errors (contract 030: connect / auth / timeout failures
/// enter the session event stream).
#[derive(Debug, thiserror::Error)]
pub enum SshError {
    /// TCP-level connection failure or unreachable host.
    #[error("ssh connect error: {0}")]
    Connect(String),
    /// Public-key / agent authentication failed.
    #[error("ssh auth error: {0}")]
    Auth(String),
    /// Channel exec / IO failure.
    #[error("ssh exec error: {0}")]
    Exec(String),
    /// The operation exceeded its deadline.
    #[error("ssh timeout")]
    Timeout,
}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        // Transport-level russh failures classify as connect/exec context;
        // callers wrap with the precise variant where they have one.
        Self::Connect(e.to_string())
    }
}

/// Connection target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHost {
    /// Hostname or IP.
    pub host: String,
    /// SSH port (default 22).
    pub port: u16,
    /// Remote login user.
    pub user: String,
}

/// Outcome of one remote command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteOutcome {
    /// Remote exit status (0 = success).
    pub exit_code: i32,
    /// Combined stdout + stderr, as a terminal session would show.
    pub output: String,
}

/// The client handler. v1 accepts the presented host key; known_hosts
/// pinning is a roadmap item (the connection still requires successful
/// key-based user auth).
#[derive(Debug)]
struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = SshError;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Default connect deadline.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default exec deadline.
const EXEC_TIMEOUT: Duration = Duration::from_mins(2);

/// An authenticated SSH session with a remote host.
pub struct SshSession {
    /// russh `Handle` is internally Arc'd and documented cheap to clone:
    /// concurrent channel opens on one connection are supported without a
    /// session-wide lock (each channel is independent server-side).
    handle: Handle<ClientHandler>,
    host: RemoteHost,
}

// The handle field is not Debug (russh); host rendering is the useful part.
#[expect(clippy::missing_fields_in_debug, reason = "russh Handle is not Debug")]
impl std::fmt::Debug for SshSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshSession")
            .field("host", &self.host)
            .finish()
    }
}

/// Opens a TCP connection to `host` under the connect deadline, mapping
/// transport failure and deadline to their error variants. Shared by every
/// connect path (key file, agent).
async fn connect_handle(host: &RemoteHost) -> Result<Handle<ClientHandler>, SshError> {
    let config = Arc::new(client::Config::default());
    let addr = (host.host.as_str(), host.port);
    let connect = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect(config, addr, ClientHandler),
    );
    match connect.await {
        Ok(Ok(handle)) => Ok(handle),
        Ok(Err(e)) => Err(SshError::Connect(e.to_string())),
        Err(_) => Err(SshError::Timeout),
    }
}

impl SshSession {
    /// Connects and authenticates with a system key file.
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Connect`] on unreachable hosts,
    /// [`SshError::Auth`] when the key is rejected, [`SshError::Timeout`]
    /// past the connect deadline.
    pub async fn connect_with_key(host: RemoteHost, key_path: &Path) -> Result<Self, SshError> {
        let key = russh::keys::load_secret_key(key_path, None)
            .map_err(|e| SshError::Auth(format!("cannot load key {}: {e}", key_path.display())))?;
        let auth_key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
        Self::connect_authenticated(host, auth_key).await
    }

    /// Connects and authenticates via the SSH agent (`SSH_AUTH_SOCK`).
    ///
    /// The agent holds the private keys and answers the server's signature
    /// challenges itself; no private key material ever leaves the agent
    /// and no password is involved.
    ///
    /// # Errors
    ///
    /// Same failure classes as [`SshSession::connect_with_key`], plus
    /// [`SshError::Auth`] when no agent is reachable or it holds no
    /// identities.
    pub async fn connect_with_agent(host: RemoteHost) -> Result<Self, SshError> {
        let mut agent = agent_client()
            .await
            .map_err(|e| SshError::Auth(format!("cannot reach SSH agent: {e}")))?;
        let identities = agent
            .request_identities()
            .await
            .map_err(|e| SshError::Auth(format!("agent identities: {e}")))?;
        if identities.is_empty() {
            return Err(SshError::Auth("agent holds no identities".to_owned()));
        }

        let mut handle = connect_handle(&host).await?;
        // Try every identity in order (OpenSSH semantics): a server that
        // rejects the first key may accept the second. `AgentClient`
        // implements `Signer`: the challenge is forwarded to the agent,
        // which signs with the held private key. Certificates authenticate
        // through their own path — the certificate itself is presented so
        // the server can validate its CA signature and principals, never
        // the naked key.
        let mut last_rejection = String::from("agent identity rejected by server");
        for identity in &identities {
            let result = match identity {
                russh::keys::agent::AgentIdentity::PublicKey { key, .. } => {
                    handle
                        .authenticate_publickey_with(
                            host.user.clone(),
                            key.clone(),
                            None,
                            &mut agent,
                        )
                        .await
                }
                russh::keys::agent::AgentIdentity::Certificate { certificate, .. } => {
                    handle
                        .authenticate_certificate_with(
                            host.user.clone(),
                            certificate.clone(),
                            None,
                            &mut agent,
                        )
                        .await
                }
            };
            match result {
                Ok(russh::client::AuthResult::Success) => {
                    return Ok(Self { handle, host });
                }
                Ok(russh::client::AuthResult::Failure { .. }) => {
                    "agent identities rejected by server".clone_into(&mut last_rejection);
                }
                Err(e) => return Err(SshError::Auth(format!("agent sign: {e}"))),
            }
        }
        Err(SshError::Auth(last_rejection))
    }

    /// Shared authenticated-connect path for key-file auth.
    async fn connect_authenticated(
        host: RemoteHost,
        key: PrivateKeyWithHashAlg,
    ) -> Result<Self, SshError> {
        let mut handle = connect_handle(&host).await?;
        let result = handle
            .authenticate_publickey(host.user.clone(), key)
            .await
            .map_err(|e| SshError::Auth(e.to_string()))?;
        match result {
            russh::client::AuthResult::Success => Ok(Self { handle, host }),
            russh::client::AuthResult::Failure { .. } => {
                Err(SshError::Auth("public key rejected".to_owned()))
            }
        }
    }

    /// The remote host this session talks to.
    #[must_use]
    pub fn host(&self) -> &RemoteHost {
        &self.host
    }

    /// Executes a command on the remote host (zero-install: plain exec,
    /// no shadow code on the remote side).
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Exec`] on channel failures or
    /// [`SshError::Timeout`] past the exec deadline.
    pub async fn exec(&self, command: &str) -> Result<RemoteOutcome, SshError> {
        let handle = &self.handle;
        let mut channel = handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Exec(e.to_string()))?;
        channel
            .exec(true, command.as_bytes().to_vec())
            .await
            .map_err(|e| SshError::Exec(e.to_string()))?;
        let mut output = Vec::new();
        let mut exit_code = 0;
        let exec = tokio::time::timeout(EXEC_TIMEOUT, async {
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Data { data }) => output.extend_from_slice(&data),
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        output.extend_from_slice(&data);
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        exit_code = exit_status as i32;
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break,
                    _ => {}
                }
            }
        });
        match exec.await {
            Ok(()) => Ok(RemoteOutcome {
                exit_code,
                output: String::from_utf8_lossy(&output).into_owned(),
            }),
            Err(_) => Err(SshError::Timeout),
        }
    }

    /// Reads a remote file into a string.
    ///
    /// # Errors
    ///
    /// Propagates [`SshError::Exec`] when the `cat` pipeline fails.
    pub async fn read_file(&self, path: &str) -> Result<String, SshError> {
        let outcome = self.exec(&format!("cat -- {}", shell_quote(path))).await?;
        if outcome.exit_code == 0 {
            Ok(outcome.output)
        } else {
            Err(SshError::Exec(format!(
                "cat {path} failed with {}",
                outcome.exit_code
            )))
        }
    }

    /// Writes a string to a remote file through stdin, then reads it back
    /// to verify the round-trip.
    ///
    /// The channel is split so stdin writes and remote output drain
    /// concurrently: a remote pipeline that writes more than the channel
    /// window before consuming all of stdin would otherwise deadlock both
    /// sides until the exec deadline.
    ///
    /// # Errors
    ///
    /// Propagates [`SshError::Exec`] on pipeline failure or verification
    /// mismatch.
    pub async fn write_file(&self, path: &str, contents: &str) -> Result<(), SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Exec(e.to_string()))?;
        let pipeline = format!("cat > {}", shell_quote(path));
        let (mut reader, writer_half) = channel.split();
        writer_half
            .exec(true, pipeline.as_bytes().to_vec())
            .await
            .map_err(|e| SshError::Exec(e.to_string()))?;
        let writer = writer_half.make_writer();

        let contents_bytes = contents.as_bytes().to_owned();
        let write_task = tokio::spawn(async move {
            let mut writer = writer;
            let outcome = async {
                writer
                    .write_all(&contents_bytes)
                    .await
                    .map_err(|e| format!("stdin write: {e}"))?;
                writer
                    .shutdown()
                    .await
                    .map_err(|e| format!("stdin close: {e}"))
            }
            .await;
            drop(writer);
            outcome
        });

        let mut status = None;
        let drain = tokio::time::timeout(EXEC_TIMEOUT, async {
            loop {
                match reader.wait().await {
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        status = Some(exit_status as i32);
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break,
                    _ => {}
                }
            }
        });
        let (drain_result, write_result) = tokio::join!(drain, write_task);
        if drain_result.is_err() {
            // Drain timed out but the write side is joined, so no writer
            // outlives this call; the channel tears down with the function.
            // Attach the stdin state so callers can distinguish a partial
            // write from a clean cancel (the error Display carries it into
            // the session event stream, contract 030).
            let write_note = match write_result {
                Ok(Ok(())) => ", stdin fully written".to_owned(),
                Ok(Err(e)) => format!(", stdin write state: {e}"),
                Err(_) => ", stdin write task lost".to_owned(),
            };
            let mut message = SshError::Timeout.to_string();
            message.push_str(&write_note);
            return Err(SshError::Exec(message));
        }
        write_result
            .map_err(|e| SshError::Exec(format!("stdin write task: {e}")))?
            .map_err(|e| SshError::Exec(format!("stdin write: {e}")))?;
        if status != Some(0) {
            return Err(SshError::Exec(format!(
                "write to {path} failed with status {status:?}"
            )));
        }
        // Round-trip verification: read back and compare.
        let verify = self.read_file(path).await?;
        if verify == contents {
            Ok(())
        } else {
            Err(SshError::Exec(format!(
                "write to {path} verification mismatch"
            )))
        }
    }
}

/// Minimal single-word shell quoting for paths we interpolate.
fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Builds the session event for an SSH failure (errors enter the session
/// event stream, contract 030).
#[must_use]
pub fn ssh_error_event(seq: u64, turn_id: &str, error: &SshError) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: EventKind::Error {
            kind: "ssh".to_owned(),
            message: error.to_string(),
        },
    }
}

/// Redacts password-shaped secrets from a string before it may enter any
/// log (contract 030: no password plaintext on disk or in session logs).
///
/// Delegates to the workspace-wide redaction (`shadow-audit`): every
/// occurrence of every sensitive key is replaced in one pass, so SSH logs
/// and audit records can never disagree on what counts as a secret.
#[must_use]
pub fn redact_passwords(text: &str) -> String {
    shadow_audit::sanitize_text(text)
}

/// Opens the platform agent client (Unix: `SSH_AUTH_SOCK` UDS).
#[cfg(unix)]
async fn agent_client()
-> Result<russh::keys::agent::client::AgentClient<tokio::net::UnixStream>, russh::keys::Error> {
    russh::keys::agent::client::AgentClient::connect_env().await
}

/// Windows agent path: the OpenSSH agent named pipe (the standard pipe
/// name for the ssh-agent service shipped with OpenSSH for Windows).
/// `PageantStream` lives in a private russh dependency and cannot be
/// named here; the named-pipe client is the public cross-platform API.
#[cfg(windows)]
async fn agent_client() -> Result<
    russh::keys::agent::client::AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>,
    russh::keys::Error,
> {
    russh::keys::agent::client::AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await
}
