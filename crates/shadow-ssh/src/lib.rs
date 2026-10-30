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
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use russh::ChannelMsg;
use russh::client::{self, Handle};
use russh::keys::key::PrivateKeyWithHashAlg;
use shadow_protocol::{Event, EventKind, POST_CAP_GRACE};
use tokio::io::AsyncWriteExt as _;

/// SSH transport errors (contract 030: connect / auth / timeout failures
/// enter the session event stream).
#[derive(Debug, thiserror::Error)]
pub enum SshError {
    /// TCP-level connection failure or unreachable host.
    #[error("ssh connect error: {0}")]
    Connect(String),
    /// Public-key / agent authentication failed, or the known_hosts file
    /// could not be read or parsed (contract 120: the check itself must
    /// fail closed, never degrade to unvalidated acceptance).
    #[error("ssh auth error: {0}")]
    Auth(String),
    /// The server presented a key different from the one recorded in
    /// known_hosts — a possible MITM indicator. Carried as its own variant
    /// (rather than folding into [`SshError::Auth`]) so callers can tell a
    /// key-change apart from a credential or file problem at the type
    /// level.
    #[error("ssh host key changed: {0}")]
    HostKeyChanged(String),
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
    /// The output was cut at the collection cap (SS-N5, 2026-10-05
    /// 批3c修订): the load-bearing truth — the in-band `[truncated]`
    /// marker text can be forged by remote file content, so structured
    /// consumers judge on this flag, never on the text.
    pub truncated: bool,
}

/// How the connect path resolves the known_hosts file against which the
/// server host key is validated (contract 120).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownHostsPolicy {
    /// Resolve `~/.ssh/known_hosts` (`HOME`, `USERPROFILE` fallback). The
    /// production default: a host whose key is already recorded must match
    /// it, and a host not yet recorded is accepted ONCE and its key learned
    /// into the file (real TOFU), so the next connection validates
    /// strictly. When no known_hosts path is resolvable (no HOME and no
    /// USERPROFILE) the connection is refused — the check must never
    /// degrade to accepting every key.
    Default,
    /// Validate against exactly this file with the same fail-closed TOFU:
    /// a recorded host must match, an unrecorded host is accepted once and
    /// learned into this file, and a changed key refuses the connection.
    /// The test injection surface: no ambient home resolution.
    Path(PathBuf),
    /// Disable validation entirely; every key is accepted with a warning.
    /// This is the ONLY policy that accepts unvalidated keys — an explicit
    /// operator opt-in, never a resolution failure.
    Disabled,
}

impl KnownHostsPolicy {
    /// The concrete file this policy validates against, if any.
    fn resolved_path(&self) -> Option<PathBuf> {
        match self {
            Self::Default => default_known_hosts_path(),
            Self::Path(path) => Some(path.clone()),
            Self::Disabled => None,
        }
    }
}

/// The client handler with known_hosts server-key validation (contract 120).
///
/// Fail-closed TOFU. A host already recorded in known_hosts must present
/// the recorded key, else the connection is refused
/// ([`SshError::HostKeyChanged`]). A host not yet recorded is accepted ONCE
/// and its key learned into the file (real TOFU — the next connection then
/// validates strictly), so the "unknown host" state never persists. When
/// the configured policy resolves no known_hosts path at all (the `Default`
/// policy with neither HOME nor USERPROFILE set), the connection is refused
/// — the check must never degrade to accepting every key. Only an explicit
/// `KnownHostsPolicy::Disabled` accepts unvalidated keys, and it warns.
struct ClientHandler {
    /// The connect target, used to locate the host's lines in known_hosts.
    host: String,
    port: u16,
    /// The resolved known_hosts file to validate against. `None` here means
    /// the `Default` policy resolved no path (no HOME / USERPROFILE) — a
    /// hard failure, NOT the accept-all path; accept-all lives only behind
    /// the explicit `Disabled` policy (`strict: false`).
    known_hosts: Option<PathBuf>,
    /// False only for an explicit `KnownHostsPolicy::Disabled` (the
    /// operator-opted-in accept-all). True for `Default`/`Path`.
    strict: bool,
    /// Warnings collected during the handshake, drained by the caller after
    /// connect (success or failure) so they can enter the session event
    /// stream.
    warnings: Arc<Mutex<Vec<String>>>,
}

impl client::Handler for ClientHandler {
    type Error = SshError;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        let Some(path) = &self.known_hosts else {
            if self.strict {
                // The Default policy resolved no known_hosts path (no HOME
                // and no USERPROFILE): refuse rather than accept every key
                // — a resolution failure must fail closed, never open.
                return Err(SshError::Auth(
                    "no known_hosts file resolvable (no HOME/USERPROFILE); \
                     refusing unverified host key"
                        .to_owned(),
                ));
            }
            self.warn("known_hosts validation disabled; accepting unverified host key");
            return Ok(true);
        };
        match russh::keys::known_hosts::check_known_hosts_path(
            &self.host,
            self.port,
            server_public_key,
            path,
        ) {
            Ok(true) => Ok(true),
            Ok(false) => {
                // Unknown host: accept once, learn the key (real TOFU), and
                // warn. The next connection validates strictly against the
                // learned entry, so this state cannot persist.
                match russh::keys::known_hosts::learn_known_hosts_path(
                    &self.host,
                    self.port,
                    server_public_key,
                    path,
                ) {
                    Ok(()) => {
                        self.warn("host not in known_hosts; accepted and recorded this host key");
                        Ok(true)
                    }
                    Err(e) => Err(SshError::Auth(format!(
                        "host not in known_hosts and failed to record it: {e}"
                    ))),
                }
            }
            Err(russh::keys::Error::KeyChanged { line }) => Err(SshError::HostKeyChanged(format!(
                "host key changed (known_hosts line {line}); refusing connection"
            ))),
            Err(e) => Err(SshError::Auth(format!(
                "known_hosts validation failed: {e}"
            ))),
        }
    }
}

impl ClientHandler {
    fn warn(&mut self, message: &str) {
        if let Ok(mut warnings) = self.warnings.lock() {
            warnings.push(message.to_owned());
        }
    }
}

/// Default connect deadline.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default exec deadline.
const EXEC_TIMEOUT: Duration = Duration::from_mins(2);
/// The deadline one write_file call (stdin write + remote drain) is bounded
/// by: the same value as the exec deadline today, now enforced as ONE bound
/// over the whole call instead of only the drain (third-party review
/// 2026-10-05, ssh SS-6).
const WRITE_DEADLINE: Duration = Duration::from_mins(2);
/// Hard cap on remote output collected into memory during one exec /
/// read_file call (contract 120): past this the output is truncated with an
/// explicit marker. The budget point lives inside the collection loop — a
/// cap applied only after full collection would leave the collection itself
/// unbounded.
///
/// SS-4 (批4c1): the VALUE delegates to the protocol single source
/// (`CHILD_OUTPUT_CAP_BYTES`, the same 64 KiB every other collection face
/// uses), so a future cap change cannot leave ssh truncating at a different
/// point; the marker below keeps its own SHORT spelling — wire-visible
/// text, pinned verbatim by the twin guard rather than silently reworded.
pub const SSH_OUTPUT_CAP_BYTES: usize = shadow_protocol::event::CHILD_OUTPUT_CAP_BYTES;
/// Marker appended when collected output is truncated at the cap.
pub const SSH_TRUNCATED_MARKER: &str = "[truncated]";

/// A task join handle that aborts on drop (batch-review fix, 2026-10-05):
/// the `write_file` stdin writer is spawned detached — if the CALLER's
/// future is dropped mid-await (an orchestrator timeout, a session cancel),
/// the function never reaches its own unconditional `abort()`, and a bare
/// `JoinHandle` drop only DETACHES the writer, which keeps pumping stdin
/// past the call. Wrapping the handle makes the abort unconditional on
/// every exit path, the same discipline the subagent relay guard pins.
struct AbortOnDrop(tokio::task::JoinHandle<Result<(), String>>);

impl AbortOnDrop {
    /// Awaits the task through the guard: the write deadline races this
    /// future, and the guard's Drop covers the caller-cancelled path where
    /// the await never completes.
    async fn join(&mut self) -> Result<(), String> {
        let join = async { (&mut self.0).await };
        match join.await {
            Ok(outcome) => outcome,
            Err(join_error) => Err(join_error.to_string()),
        }
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Resolves when `deadline` arrives; pends forever when `None` (the
/// pre-latch phase — the grace timer only runs after the cap latched).
async fn grace_wait(deadline: Option<tokio::time::Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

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

/// The default known_hosts path (`~/.ssh/known_hosts`), resolved
/// cross-platform: `HOME` first (Unix), `USERPROFILE` fallback (Windows —
/// no `HOME` there; resolving only `HOME` would silently disable host-key
/// validation on Windows, contract 120). An EMPTY value counts as unset
/// (review fix): an empty `HOME` used to resolve a CWD-relative
/// `.ssh/known_hosts`, letting a repository-planted file answer the
/// host-key check. `None` only when neither variable carries a non-empty
/// value: the host-key check then degrades to the warning path instead of
/// failing. This face is the documented platform-home exception (contract
/// 120 pins the fallback chain and the `~/.ssh` base — not the
/// `shadow_protocol::platform` `.shadow` domain).
fn default_known_hosts_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))?;
    Some(Path::new(&home).join(".ssh").join("known_hosts"))
}

/// Optional per-connect settings shared by both connect entry points.
///
/// `warnings` receives the host-key warning MESSAGES collected during the
/// handshake (an unrecorded host accepted and learned, or an explicit
/// `Disabled` policy in use). The crate deliberately does not fabricate
/// [`Event`]s here: a session event needs a real `seq` and `turn_id` owned
/// by the session stream, so the caller (the core wiring, contract 121)
/// turns each message into an event through [`ssh_warning_event`] with
/// stream-owned coordinates (contract 120: warnings are data, not
/// pre-forged events).
#[derive(Debug, Default)]
pub struct SshConnectOptions {
    /// known_hosts resolution policy; [`KnownHostsPolicy::Default`] when
    /// unset.
    pub known_hosts: Option<KnownHostsPolicy>,
    /// Sink for host-key warning messages; dropped when unset.
    pub warnings: Option<Arc<Mutex<Vec<String>>>>,
    /// Transport keepalive interval (SS-N8, 2026-10-05 批3c修订): `None`
    /// keeps the russh default (no keepalives — a long-idle session can
    /// be silently dropped by middleboxes). A long-idle session with the
    /// interval set is detected and closed instead of half-dead.
    pub keepalive_interval: Option<Duration>,
    /// Keepalives sent without reply before the connection closes; `None`
    /// keeps the russh default.
    pub keepalive_max: Option<usize>,
}

/// Opens a TCP connection to `host` under the connect deadline, mapping
/// transport failure and deadline to their error variants. Shared by every
/// connect path (key file, agent). Handler warnings are drained on BOTH
/// the success and failure paths — a missing-known_hosts host whose
/// connection then fails still surfaces its warning (contract 120: never
/// silent).
async fn connect_handle(
    host: &RemoteHost,
    options: &SshConnectOptions,
) -> Result<Handle<ClientHandler>, SshError> {
    let known_hosts_policy = options
        .known_hosts
        .clone()
        .unwrap_or(KnownHostsPolicy::Default);
    let handler = ClientHandler {
        host: host.host.clone(),
        port: host.port,
        known_hosts: known_hosts_policy.resolved_path(),
        strict: !matches!(known_hosts_policy, KnownHostsPolicy::Disabled),
        warnings: options
            .warnings
            .clone()
            .unwrap_or_else(|| Arc::new(Mutex::new(Vec::new()))),
    };
    let warnings = Arc::clone(&handler.warnings);
    let mut config = client::Config::default();
    if let Some(interval) = options.keepalive_interval {
        config.keepalive_interval = Some(interval);
        if let Some(max) = options.keepalive_max {
            config.keepalive_max = max;
        }
    }
    let config = Arc::new(config);
    let addr = (host.host.as_str(), host.port);
    let connect = tokio::time::timeout(CONNECT_TIMEOUT, client::connect(config, addr, handler));
    let result = match connect.await {
        Ok(inner) => inner,
        Err(_) => Err(SshError::Timeout),
    };
    drain_warnings(&warnings, options.warnings.as_ref());
    result
}

/// Moves handler warnings into the caller's sink, when one was provided.
/// Safe on both connect outcomes and against a poisoned lock (an empty
/// drain beats blocking the connect path).
fn drain_warnings(collected: &Arc<Mutex<Vec<String>>>, sink: Option<&Arc<Mutex<Vec<String>>>>) {
    let Some(sink) = sink else { return };
    let drained = collected
        .lock()
        .map(|mut w| std::mem::take(&mut *w))
        .unwrap_or_default();
    if let Ok(mut sink) = sink.lock() {
        sink.extend(drained);
    }
}

impl SshSession {
    /// Connects and authenticates with a system key file.
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Connect`] on unreachable hosts,
    /// [`SshError::Auth`] when the key is rejected or known_hosts cannot be
    /// read, [`SshError::HostKeyChanged`] when the server key differs from
    /// the recorded one, [`SshError::Timeout`] past the connect deadline.
    pub async fn connect_with_key(
        host: RemoteHost,
        key_path: &Path,
        options: &SshConnectOptions,
    ) -> Result<Self, SshError> {
        let key = russh::keys::load_secret_key(key_path, None)
            .map_err(|e| SshError::Auth(format!("cannot load key {}: {e}", key_path.display())))?;
        let auth_key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
        Self::connect_authenticated(host, auth_key, options).await
    }

    /// Connects and authenticates with a password (REQ-SHADOW-040-SSH):
    /// the password arrives already resolved from the vault by the caller
    /// and is forwarded to russh's password authentication. The value is
    /// never logged — failures surface through [`SshError::Auth`] whose
    /// message carries only the russh transport text.
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Connect`] on unreachable hosts,
    /// [`SshError::Auth`] when the password is rejected or known_hosts
    /// cannot be read, [`SshError::HostKeyChanged`] when the server key
    /// differs from the recorded one, [`SshError::Timeout`] past the
    /// connect deadline.
    pub async fn connect_with_password(
        host: RemoteHost,
        password: &str,
        options: &SshConnectOptions,
    ) -> Result<Self, SshError> {
        let mut handle = connect_handle(&host, options).await?;
        let result = handle
            .authenticate_password(host.user.clone(), password)
            .await
            .map_err(|e| SshError::Auth(e.to_string()))?;
        match result {
            russh::client::AuthResult::Success => Ok(Self { handle, host }),
            russh::client::AuthResult::Failure { .. } => {
                Err(SshError::Auth("password rejected".to_owned()))
            }
        }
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
    pub async fn connect_with_agent(
        host: RemoteHost,
        options: &SshConnectOptions,
    ) -> Result<Self, SshError> {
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

        let mut handle = connect_handle(&host, options).await?;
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
        options: &SshConnectOptions,
    ) -> Result<Self, SshError> {
        let mut handle = connect_handle(&host, options).await?;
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
    /// Output collection is capped at [`SSH_OUTPUT_CAP_BYTES`] inside the
    /// collection loop: past the cap the output is truncated with an
    /// explicit marker instead of buffering without bound. A channel that
    /// closes without delivering an `ExitStatus` frame is an error — a
    /// dropped connection is not a silent exit 0 (contract 120).
    ///
    /// Once the cap latches, further data is discarded but the channel
    /// keeps draining to its natural end: closing the channel proactively
    /// would forfeit the `ExitStatus` frame, which this contract defines as
    /// an error — truncation is bounded memory, not a truncated session.
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Exec`] on channel failures, when the channel
    /// closes without an exit status, or [`SshError::Timeout`] past the
    /// exec deadline.
    pub async fn exec(&self, command: &str) -> Result<RemoteOutcome, SshError> {
        self.exec_bounded(command, EXEC_TIMEOUT).await
    }

    /// The deadline-parameterized exec body (SS-N4, 2026-10-05 批3c修订):
    /// the inner collection bound follows the caller's tool timeout
    /// instead of the fixed 2-minute constant, so a legitimately longer
    /// tool timeout is no longer silently cut short. `Self::exec` keeps
    /// the default bound.
    ///
    /// # Errors
    ///
    /// Returns [`SshError::Exec`] on channel failures, when the channel
    /// closes without an exit status, or [`SshError::Timeout`] past the
    /// deadline.
    pub async fn exec_bounded(
        &self,
        command: &str,
        deadline: Duration,
    ) -> Result<RemoteOutcome, SshError> {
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
        let mut truncated = false;
        let mut exit_code: Option<i32> = None;
        // Contract 127/128 批2修订 (third-party review SS-N1/N2): once the
        // cap latches the drain is bounded by the family grace window
        // (min(POST_CAP_GRACE, EXEC_TIMEOUT)) — an immortal remote producer
        // (`yes`) is deadline-aborted with the partial output carried
        // instead of hanging the full 2-minute exec deadline. A natural
        // Close before the grace expiry still wins: the real exit status
        // survives (contract 120's "truncation is bounded memory, not a
        // truncated session" holds — the grace expiry reports the abort as
        // exit 124, the GNU timeout convention, never a fake success).
        let exec = tokio::time::timeout(deadline, async {
            let mut grace_deadline: Option<tokio::time::Instant> = None;
            loop {
                if let Some(deadline) = grace_deadline
                    && tokio::time::Instant::now() >= deadline
                {
                    truncated = true;
                    break;
                }
                tokio::select! {
                    message = channel.wait() => match message {
                        Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                            collect_capped(&mut output, &data, &mut truncated);
                            if truncated && grace_deadline.is_none() {
                                grace_deadline = Some(
                                    tokio::time::Instant::now() + POST_CAP_GRACE.min(deadline),
                                );
                            }
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            exit_code = Some(exit_status as i32);
                        }
                        // EOF is NOT a terminator: RFC 4254 §5.3 lets the server
                        // deliver exit-status after EOF (OpenSSH reaps the child
                        // only after stdout closes). Only a Close frame or a
                        // dropped channel (None) ends the stream (contract 120).
                        Some(ChannelMsg::Close) | None => break,
                        _ => (),
                    },
                    () = grace_wait(grace_deadline) => {
                        truncated = true;
                        break;
                    }
                }
            }
        });
        if let Ok(()) = exec.await {
            let Some(exit_code) = exit_code else {
                // Either the channel closed without an exit status (a
                // broken connection — reporting 0 would fake a success,
                // contract 120) or the grace expiry aborted an immortal
                // producer. The truncated partial-output face carries
                // the marker and exit 124 so the model sees the
                // collected output; an UNTRUNCATED close without a
                // status stays a hard error.
                if truncated {
                    let output = finish_capped_output(&output, true);
                    return Ok(RemoteOutcome {
                        exit_code: 124,
                        output,
                        truncated: true,
                    });
                }
                return Err(SshError::Exec(
                    "channel closed without an exit status".to_owned(),
                ));
            };
            let output = finish_capped_output(&output, truncated);
            Ok(RemoteOutcome {
                exit_code,
                output,
                truncated,
            })
        } else {
            // SS-N2: the exec deadline expiry no longer discards the
            // collected bounded output — the partial bytes ride the
            // truncation marker with the timeout convention exit 124.
            let _ = exit_code;
            let output = finish_capped_output(&output, true);
            Ok(RemoteOutcome {
                exit_code: 124,
                output,
                truncated: true,
            })
        }
    }

    /// Reads a remote file into a string. The read-back is subject to the
    /// same [`SSH_OUTPUT_CAP_BYTES`] collection cap as exec output.
    ///
    /// # Errors
    ///
    /// Propagates [`SshError::Exec`] when `path` is empty or the `cat`
    /// pipeline fails.
    pub async fn read_file(&self, path: &str) -> Result<String, SshError> {
        self.read_file_bounded(path, EXEC_TIMEOUT).await
    }

    /// The deadline-parameterized read body (SS-N4, 2026-10-05 批3c修订):
    /// the `cat` exec runs under the caller's tool timeout.
    ///
    /// # Errors
    ///
    /// Propagates [`SshError::Exec`] for an empty path or a non-zero
    /// remote exit, and whatever [`Self::exec_bounded`] propagates.
    pub async fn read_file_bounded(
        &self,
        path: &str,
        deadline: Duration,
    ) -> Result<String, SshError> {
        if path.is_empty() {
            // An empty path would interpolate into `cat -- ` and hang on
            // stdin until the deadline; reject immediately (contract 120).
            return Err(SshError::Exec("empty remote path".to_owned()));
        }
        let outcome = self
            .exec_bounded(&format!("cat -- {}", shell_quote(path)), deadline)
            .await?;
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
    /// to verify the round-trip. The round-trip read-back runs only when
    /// the content is within [`SSH_OUTPUT_CAP_BYTES`]; larger writes are
    /// verified by exit status alone (a full read-back would double the
    /// memory for content already known to exceed the cap).
    ///
    /// The channel is split so stdin writes and remote output drain
    /// concurrently: a remote pipeline that writes more than the channel
    /// window before consuming all of stdin would otherwise deadlock both
    /// sides until the exec deadline.
    ///
    /// # Errors
    ///
    /// Propagates [`SshError::Exec`] when `path` is empty, on pipeline
    /// failure, or on verification mismatch.
    pub async fn write_file(&self, path: &str, contents: &str) -> Result<(), SshError> {
        self.write_file_bounded(path, contents, WRITE_DEADLINE)
            .await
    }

    /// The bounded body behind [`Self::write_file`] (third-party review
    /// 2026-10-05, ssh SS-6): `deadline` bounds the WHOLE call — stdin
    /// write AND remote drain race it, and the write task is aborted
    /// unconditionally on the way out, so no writer outlives the call.
    /// The test surface passes a short deadline; production passes
    /// [`WRITE_DEADLINE`].
    pub async fn write_file_bounded(
        &self,
        path: &str,
        contents: &str,
        deadline: Duration,
    ) -> Result<(), SshError> {
        if path.is_empty() {
            // Same immediate rejection as read_file (contract 120).
            return Err(SshError::Exec("empty remote path".to_owned()));
        }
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
        let mut write_task = AbortOnDrop(tokio::spawn(async move {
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
        }));

        let mut status = None;
        let drain = tokio::time::timeout(deadline, async {
            loop {
                match reader.wait().await {
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        status = Some(exit_status as i32);
                    }
                    // Same EOF semantics as exec: exit-status may legally
                    // arrive after EOF (contract 120); only Close or a
                    // dropped channel ends the drain.
                    Some(ChannelMsg::Close) | None => break,
                    _ => {}
                }
            }
        });
        // Both faces are bounded by the SAME deadline (third-party review
        // 2026-10-05, ssh SS-6/SS-N3): the write task rode the join with no
        // timeout of its own, so a stalled stdin write stretched the call
        // past the exec deadline with no bound — and, on a cancel, dropping
        // the join handle only DETACHED the writer, which kept writing past
        // the call. Now the writer races the same EXEC_TIMEOUT and the
        // handle is ABORTED unconditionally below: the whole call stays
        // inside one deadline and no writer outlives it.
        let (drain_result, write_result) =
            tokio::join!(drain, tokio::time::timeout(deadline, write_task.join()),);
        // Unconditional abort (SS-N3): a completed task ignores it; a task
        // that outlived one of the two deadlines above is torn down here —
        // and the AbortOnDrop guard covers the caller-cancelled path where
        // this line is never reached at all.
        write_task.0.abort();
        if drain_result.is_err() {
            // Drain timed out. Attach the stdin state so callers can
            // distinguish a partial write from a clean cancel (the error
            // Display carries it into the session event stream, contract
            // 030).
            let write_note = match write_result {
                Ok(Ok(())) => ", stdin fully written".to_owned(),
                Ok(Err(e)) => format!(", stdin write state: {e}"),
                Err(_) => ", stdin write timed out".to_owned(),
            };
            let mut message = SshError::Timeout.to_string();
            message.push_str(&write_note);
            return Err(SshError::Exec(message));
        }
        match write_result {
            // The write face itself timed out (drain finished first).
            Err(_) => {
                return Err(SshError::Exec(format!(
                    "stdin write exceeded the {deadline:?} deadline"
                )));
            }
            Ok(Err(e)) => return Err(SshError::Exec(format!("stdin write: {e}"))),
            Ok(Ok(())) => {}
        }
        if status != Some(0) {
            return Err(SshError::Exec(format!(
                "write to {path} failed with status {status:?}"
            )));
        }
        // Round-trip verification: read back and compare, only when the
        // content fits the read-back cap (contract 120: an oversized write
        // verifies by exit status, not by doubling memory).
        if contents.len() <= SSH_OUTPUT_CAP_BYTES {
            let verify = self.read_file(path).await?;
            if verify != contents {
                return Err(SshError::Exec(format!(
                    "write to {path} verification mismatch"
                )));
            }
        }
        Ok(())
    }
}

/// Appends `data` to `output` under the collection cap: whole chunks while
/// under the cap, a partial slice at the boundary, nothing once past it.
/// `truncated` latches so the caller can append the marker.
fn collect_capped(output: &mut Vec<u8>, data: &[u8], truncated: &mut bool) {
    if output.len() >= SSH_OUTPUT_CAP_BYTES {
        *truncated = true;
        return;
    }
    let room = SSH_OUTPUT_CAP_BYTES - output.len();
    if data.len() > room {
        output.extend_from_slice(&data[..room]);
        *truncated = true;
    } else {
        output.extend_from_slice(data);
    }
}

/// Renders collected bytes into the final output string: when truncation
/// latched, the marker lands inside the cap budget on a UTF-8 character
/// boundary — `String::truncate` at a raw byte cut panics on multi-byte
/// characters (CJK), so the cut walks back to the nearest boundary first.
fn finish_capped_output(raw: &[u8], truncated: bool) -> String {
    let mut output = String::from_utf8_lossy(raw).into_owned();
    if truncated {
        let mut cut = SSH_OUTPUT_CAP_BYTES.saturating_sub(SSH_TRUNCATED_MARKER.len());
        while cut > 0 && !output.is_char_boundary(cut) {
            cut -= 1;
        }
        output.truncate(cut);
        output.push_str(SSH_TRUNCATED_MARKER);
    }
    output
}

/// Minimal single-word shell quoting for paths we interpolate. The empty
/// string is quoted (`''`) so it never interpolates into a bare `cat -- `
/// that would hang on stdin (contract 120 defense-in-depth; callers reject
/// empty paths earlier).
fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '~'))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Builds the session event for a host-key warning (kind="ssh_host_key"):
/// the message comes from [`SshConnectOptions::warnings`] collected during
/// the handshake (missing known_hosts, unknown host — contract 120: never
/// silent). The caller supplies stream-owned `seq`/`turn_id`; the crate
/// never fabricates event coordinates itself.
#[must_use]
pub fn ssh_warning_event(seq: u64, turn_id: &str, message: &str) -> Event {
    ssh_event(seq, turn_id, "ssh_host_key", message)
}

/// Single constructor for SSH stream events: both the error and the
/// host-key warning shapes share one field layout so they cannot drift.
fn ssh_event(seq: u64, turn_id: &str, kind: &str, message: &str) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
        origin: None,
    }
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
