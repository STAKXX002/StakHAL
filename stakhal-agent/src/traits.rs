use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use ureq::http::Uri;

pub const MAX_REDIRECTS: usize = 5;
pub const USER_AGENT: &str = concat!("stakhal-agent/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("refused URL '{url}': {reason}")]
    DisallowedUrl { url: String, reason: String },
    #[error("too many HTTP redirects (>{MAX_REDIRECTS})")]
    TooManyRedirects,
    #[error("redirect response ({status}) missing valid Location header")]
    MissingRedirectLocation { status: u16 },
    #[error("response body exceeded maximum allowed size of {max_bytes} bytes")]
    SizeLimitExceeded { max_bytes: u64 },
    #[error("HTTP request failed: {0}")]
    Transport(String),
    #[error("HTTP response status {status} from '{url}'")]
    UnexpectedStatus { status: u16, url: String },
}

pub struct RawHttpResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub location: Option<String>,
    pub body: Box<dyn Read + Send>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

pub trait HttpTransport {
    fn get_raw(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<RawHttpResponse, HttpError>;
}

/// Real `ureq` transport using rustls (no OpenSSL), disabling automatic redirects so the agent
/// validates every redirect hop against `allowed_hosts` and `https://`.
pub struct UreqHttpTransport;

impl UreqHttpTransport {
    fn base_config_builder(
        timeout: Duration,
    ) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
    }

    fn call_agent(
        agent: &ureq::Agent,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<RawHttpResponse, HttpError> {
        let mut req = agent.get(url).header("User-Agent", USER_AGENT);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = req
            .call()
            .map_err(|e| HttpError::Transport(sanitize_http_err(&e.to_string())))?;
        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let reader = resp.into_body().into_reader();
        Ok(RawHttpResponse {
            status,
            etag,
            location,
            body: Box::new(reader),
        })
    }
}

impl HttpTransport for UreqHttpTransport {
    fn get_raw(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<RawHttpResponse, HttpError> {
        let agent: ureq::Agent = Self::base_config_builder(timeout).build().into();
        Self::call_agent(&agent, url, headers)
    }
}

fn sanitize_http_err(msg: &str) -> String {
    // Defense in depth: never echo header secrets if an underlying error includes request lines.
    msg.lines().next().unwrap_or(msg).to_string()
}

/// Validate that `url` uses `https://` and targets one of `allowed_hosts`.
pub fn validate_https_allowed_url(url: &str, allowed_hosts: &[String]) -> Result<Uri, HttpError> {
    let uri: Uri = url.parse().map_err(|e| HttpError::DisallowedUrl {
        url: url.to_string(),
        reason: format!("invalid URI: {e}"),
    })?;
    if uri.scheme_str() != Some("https") {
        return Err(HttpError::DisallowedUrl {
            url: url.to_string(),
            reason: "only HTTPS URLs are permitted".to_string(),
        });
    }
    let Some(host) = uri.host() else {
        return Err(HttpError::DisallowedUrl {
            url: url.to_string(),
            reason: "URL is missing a host".to_string(),
        });
    };
    let host_lower = host.to_ascii_lowercase();
    if !allowed_hosts
        .iter()
        .any(|allowed| allowed.trim().to_ascii_lowercase() == host_lower)
    {
        return Err(HttpError::DisallowedUrl {
            url: url.to_string(),
            reason: format!("host '{host}' is not in allowed_hosts"),
        });
    }
    Ok(uri)
}

fn resolve_redirect_url(base: &Uri, location: &str) -> Result<String, HttpError> {
    if location.contains("://") {
        return Ok(location.to_string());
    }
    if let Some(rest) = location.strip_prefix("//") {
        let scheme = base.scheme_str().unwrap_or("https");
        return Ok(format!("{scheme}://{rest}"));
    }
    if location.starts_with('/') {
        let scheme = base.scheme_str().unwrap_or("https");
        let authority = base
            .authority()
            .map(|a| a.as_str())
            .ok_or(HttpError::MissingRedirectLocation { status: 302 })?;
        return Ok(format!("{scheme}://{authority}{location}"));
    }
    Err(HttpError::DisallowedUrl {
        url: location.to_string(),
        reason: "unsupported relative redirect Location".to_string(),
    })
}

/// Stream a response body into a vector while enforcing `max_bytes` incrementally.
pub fn read_bounded(mut reader: impl Read, max_bytes: u64) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|e| HttpError::Transport(format!("stream read error: {e}")))?;
        if n == 0 {
            break;
        }
        let next_len = (out.len() as u64).saturating_add(n as u64);
        if next_len > max_bytes {
            return Err(HttpError::SizeLimitExceeded { max_bytes });
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

/// Execute an HTTPS GET validating URL + all redirect hops against `allowed_hosts` and bounding
/// response body size while streaming.
pub fn http_get_checked(
    transport: &dyn HttpTransport,
    url: &str,
    extra_headers: &[(&str, &str)],
    bearer_token: Option<&str>,
    allowed_hosts: &[String],
    timeout: Duration,
    max_bytes: u64,
) -> Result<HttpResponse, HttpError> {
    let initial_uri = validate_https_allowed_url(url, allowed_hosts)?;
    let initial_host = initial_uri.host().unwrap_or_default().to_ascii_lowercase();
    let mut current_url = url.to_string();
    let mut current_uri = initial_uri;

    for _hop in 0..=MAX_REDIRECTS {
        let cur_host = current_uri.host().unwrap_or_default().to_ascii_lowercase();
        let mut hdrs: Vec<(&str, String)> = extra_headers
            .iter()
            .map(|(k, v)| (*k, (*v).to_string()))
            .collect();
        // Send bearer token only to the initial API host, never after cross-host redirects.
        if cur_host == initial_host {
            if let Some(tok) = bearer_token {
                hdrs.push(("Authorization", format!("Bearer {tok}")));
            }
        }
        let header_refs: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

        let raw = transport.get_raw(&current_url, &header_refs, timeout)?;
        if matches!(raw.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = raw.location.as_deref() else {
                return Err(HttpError::MissingRedirectLocation { status: raw.status });
            };
            let next_url = resolve_redirect_url(&current_uri, loc)?;
            current_uri = validate_https_allowed_url(&next_url, allowed_hosts)?;
            current_url = next_url;
            continue;
        }

        if raw.status == 304 {
            return Ok(HttpResponse {
                status: 304,
                etag: raw.etag,
                body: Vec::new(),
            });
        }

        if !(200..300).contains(&raw.status) {
            return Err(HttpError::UnexpectedStatus {
                status: raw.status,
                url: current_url,
            });
        }

        let body = read_bounded(raw.body, max_bytes)?;
        return Ok(HttpResponse {
            status: raw.status,
            etag: raw.etag,
            body,
        });
    }

    Err(HttpError::TooManyRedirects)
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error("invalid argument '{arg}': {reason}")]
    InvalidArgument { arg: String, reason: String },
    #[error("failed to execute '{program}': {source}")]
    SpawnFailed {
        program: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("gate command exited abnormally without status code")]
    NoExitCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait CliRunner {
    fn run_cli(&self, cli_path: &Path, args: &[String]) -> Result<CliExecResult, CliError>;
    fn run_gate(&self, argv: &[String]) -> Result<CliExecResult, CliError>;
}

/// Real process runner using `std::process::Command` directly without any shell.
pub struct ProcessCliRunner;

impl ProcessCliRunner {
    fn exec_direct(program: &Path, args: &[String]) -> Result<CliExecResult, CliError> {
        if program.as_os_str().is_empty() {
            return Err(CliError::InvalidArgument {
                arg: "program".to_string(),
                reason: "executable path is empty".to_string(),
            });
        }
        for a in args {
            if a.contains('\0') {
                return Err(CliError::InvalidArgument {
                    arg: a.clone(),
                    reason: "argument contains NUL byte".to_string(),
                });
            }
        }
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|source| CliError::SpawnFailed {
                program: program.to_path_buf(),
                source,
            })?;
        Ok(CliExecResult {
            exit_code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

impl CliRunner for ProcessCliRunner {
    fn run_cli(&self, cli_path: &Path, args: &[String]) -> Result<CliExecResult, CliError> {
        Self::exec_direct(cli_path, args)
    }

    fn run_gate(&self, argv: &[String]) -> Result<CliExecResult, CliError> {
        let Some((program, rest)) = argv.split_first() else {
            return Ok(CliExecResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            });
        };
        Self::exec_direct(Path::new(program), rest)
    }
}

/// Validate strict release tag syntax `^v[0-9]+\.[0-9]+\.[0-9]+$`.
pub fn validate_release_tag(tag: &str) -> Result<(), CliError> {
    if !is_strict_release_tag(tag) {
        return Err(CliError::InvalidArgument {
            arg: tag.to_string(),
            reason: "tag must match ^v[0-9]+\\.[0-9]+\\.[0-9]+$".to_string(),
        });
    }
    Ok(())
}

pub fn is_strict_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [a, b, c]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Ensure an artifact path passed to `stakhal-cli` stays strictly inside `state_dir` and has no `..`.
pub fn validate_state_artifact_path(
    state_dir: &Path,
    artifact: &Path,
) -> Result<PathBuf, CliError> {
    if artifact.as_os_str().is_empty() {
        return Err(CliError::InvalidArgument {
            arg: String::new(),
            reason: "artifact path is empty".to_string(),
        });
    }
    for comp in artifact.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(CliError::InvalidArgument {
                arg: artifact.display().to_string(),
                reason: "path must not contain '..'".to_string(),
            });
        }
    }
    let state_canon = if state_dir.exists() {
        state_dir
            .canonicalize()
            .map_err(|e| CliError::InvalidArgument {
                arg: state_dir.display().to_string(),
                reason: format!("failed to canonicalize state_dir: {e}"),
            })?
    } else {
        state_dir.to_path_buf()
    };

    let candidate = if artifact.is_absolute() {
        if artifact.exists() {
            artifact
                .canonicalize()
                .map_err(|e| CliError::InvalidArgument {
                    arg: artifact.display().to_string(),
                    reason: format!("failed to canonicalize artifact path: {e}"),
                })?
        } else {
            artifact.to_path_buf()
        }
    } else {
        state_canon.join(artifact)
    };

    if !candidate.starts_with(&state_canon) {
        return Err(CliError::InvalidArgument {
            arg: artifact.display().to_string(),
            reason: format!(
                "artifact path must stay inside state_dir '{}'",
                state_dir.display()
            ),
        });
    }
    Ok(candidate)
}

/// Time source abstraction. Decisions MUST use `monotonic_ms()` rather than wall clock (`RTC`).
pub trait Clock {
    fn monotonic_ms(&self) -> u64;
    fn info_timestamp(&self) -> String;
    fn sleep(&self, duration: Duration);
}

pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn monotonic_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn info_timestamp(&self) -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("unix:{secs}")
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

pub mod fakes {
    use super::*;

    pub struct FakeHttpEntry {
        pub status: u16,
        pub etag: Option<String>,
        pub location: Option<String>,
        pub body: Vec<u8>,
    }

    impl FakeHttpEntry {
        pub fn ok(body: impl Into<Vec<u8>>) -> Self {
            Self {
                status: 200,
                etag: None,
                location: None,
                body: body.into(),
            }
        }

        pub fn not_modified(etag: impl Into<String>) -> Self {
            Self {
                status: 304,
                etag: Some(etag.into()),
                location: None,
                body: Vec::new(),
            }
        }

        pub fn redirect(status: u16, location: impl Into<String>) -> Self {
            Self {
                status,
                etag: None,
                location: Some(location.into()),
                body: Vec::new(),
            }
        }
    }

    pub type RecordedHttpRequest = (String, Vec<(String, String)>);

    #[derive(Default)]
    pub struct FakeHttpTransport {
        routes: RefCell<BTreeMap<String, VecDeque<Result<FakeHttpEntry, HttpError>>>>,
        pub recorded_requests: RefCell<Vec<RecordedHttpRequest>>,
    }

    impl FakeHttpTransport {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn push_ok(&self, url: impl Into<String>, body: impl Into<Vec<u8>>) {
            self.push_response(url, Ok(FakeHttpEntry::ok(body)));
        }

        pub fn push_response(
            &self,
            url: impl Into<String>,
            resp: Result<FakeHttpEntry, HttpError>,
        ) {
            self.routes
                .borrow_mut()
                .entry(url.into())
                .or_default()
                .push_back(resp);
        }
    }

    impl HttpTransport for FakeHttpTransport {
        fn get_raw(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            _timeout: Duration,
        ) -> Result<RawHttpResponse, HttpError> {
            self.recorded_requests.borrow_mut().push((
                url.to_string(),
                headers
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            ));
            let mut routes = self.routes.borrow_mut();
            let queue = routes.get_mut(url).ok_or_else(|| {
                HttpError::Transport(format!("no fake HTTP response for '{url}'"))
            })?;
            let item = queue.pop_front().ok_or_else(|| {
                HttpError::Transport(format!("fake HTTP response queue empty for '{url}'"))
            })?;
            let entry = item?;
            Ok(RawHttpResponse {
                status: entry.status,
                etag: entry.etag,
                location: entry.location,
                body: Box::new(std::io::Cursor::new(entry.body)),
            })
        }
    }

    #[derive(Default)]
    pub struct FakeCliRunner {
        cli_results: RefCell<VecDeque<Result<CliExecResult, CliError>>>,
        gate_results: RefCell<VecDeque<Result<CliExecResult, CliError>>>,
        pub cli_calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
        pub gate_calls: RefCell<Vec<Vec<String>>>,
    }

    impl FakeCliRunner {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn push_cli_ok(&self, stdout: impl Into<String>) {
            self.cli_results.borrow_mut().push_back(Ok(CliExecResult {
                exit_code: 0,
                stdout: stdout.into(),
                stderr: String::new(),
            }));
        }

        pub fn push_cli_exit(
            &self,
            exit_code: i32,
            stdout: impl Into<String>,
            stderr: impl Into<String>,
        ) {
            self.cli_results.borrow_mut().push_back(Ok(CliExecResult {
                exit_code,
                stdout: stdout.into(),
                stderr: stderr.into(),
            }));
        }

        pub fn push_gate_exit(&self, exit_code: i32) {
            self.gate_results.borrow_mut().push_back(Ok(CliExecResult {
                exit_code,
                stdout: String::new(),
                stderr: String::new(),
            }));
        }
    }

    impl CliRunner for FakeCliRunner {
        fn run_cli(&self, cli_path: &Path, args: &[String]) -> Result<CliExecResult, CliError> {
            self.cli_calls
                .borrow_mut()
                .push((cli_path.to_path_buf(), args.to_vec()));
            self.cli_results
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(CliExecResult {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                })
        }

        fn run_gate(&self, argv: &[String]) -> Result<CliExecResult, CliError> {
            self.gate_calls.borrow_mut().push(argv.to_vec());
            self.gate_results
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(CliExecResult {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                })
        }
    }

    pub struct FakeClock {
        now_ms: AtomicU64,
        pub sleeps: RefCell<Vec<Duration>>,
    }

    impl FakeClock {
        pub fn new(initial_ms: u64) -> Self {
            Self {
                now_ms: AtomicU64::new(initial_ms),
                sleeps: RefCell::new(Vec::new()),
            }
        }

        pub fn advance(&self, ms: u64) {
            self.now_ms.fetch_add(ms, Ordering::SeqCst);
        }
    }

    impl Default for FakeClock {
        fn default() -> Self {
            Self::new(1_000)
        }
    }

    impl Clock for FakeClock {
        fn monotonic_ms(&self) -> u64 {
            self.now_ms.load(Ordering::SeqCst)
        }

        fn info_timestamp(&self) -> String {
            format!("mono:{}", self.monotonic_ms())
        }

        fn sleep(&self, duration: Duration) {
            self.sleeps.borrow_mut().push(duration);
            self.advance(duration.as_millis() as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;
    use crate::config::DEFAULT_ALLOWED_HOSTS;

    fn default_hosts() -> Vec<String> {
        DEFAULT_ALLOWED_HOSTS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    #[test]
    fn refuses_http_and_disallowed_hosts_and_redirects() {
        let hosts = default_hosts();
        let fake = FakeHttpTransport::new();

        let err = http_get_checked(
            &fake,
            "http://api.github.com/repos/STAKXX002/AA_NS_STM32/releases",
            &[],
            None,
            &hosts,
            Duration::from_secs(5),
            1024,
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::DisallowedUrl { .. }));

        // Redirect from allowed host to evil host must be refused BEFORE connecting to evil host
        fake.push_response(
            "https://github.com/asset",
            Ok(FakeHttpEntry::redirect(302, "https://evil.example/payload")),
        );
        let err = http_get_checked(
            &fake,
            "https://github.com/asset",
            &[],
            Some("secret-token"),
            &hosts,
            Duration::from_secs(5),
            1024,
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::DisallowedUrl { .. }));
        assert_eq!(fake.recorded_requests.borrow().len(), 1);

        // Redirect to allowed host succeeds and strips Authorization header on cross-host hop
        fake.push_response(
            "https://github.com/asset2",
            Ok(FakeHttpEntry::redirect(
                302,
                "https://objects.githubusercontent.com/bin",
            )),
        );
        fake.push_ok("https://objects.githubusercontent.com/bin", b"firmware");
        let resp = http_get_checked(
            &fake,
            "https://github.com/asset2",
            &[],
            Some("secret-token"),
            &hosts,
            Duration::from_secs(5),
            1024,
        )
        .unwrap();
        assert_eq!(resp.body, b"firmware");
        let reqs = fake.recorded_requests.borrow();
        let second_headers = &reqs[2].1;
        assert!(!second_headers.iter().any(|(k, _)| k == "Authorization"));
    }

    #[test]
    fn enforces_streaming_size_limit_while_reading() {
        let hosts = default_hosts();
        let fake = FakeHttpTransport::new();
        fake.push_ok("https://api.github.com/big", vec![0xAA; 2048]);
        let err = http_get_checked(
            &fake,
            "https://api.github.com/big",
            &[],
            None,
            &hosts,
            Duration::from_secs(5),
            1024,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            HttpError::SizeLimitExceeded { max_bytes: 1024 }
        ));
    }

    #[test]
    fn validates_release_tags_and_state_dir_paths() {
        assert!(validate_release_tag("v0.1.0").is_ok());
        assert!(validate_release_tag("v12.34.56").is_ok());
        assert!(validate_release_tag("v0.1.0-dirty").is_err());
        assert!(validate_release_tag("v0.1.0;rm -rf").is_err());
        assert!(validate_release_tag("0.1.0").is_err());

        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        fs_create_dir_all_for_test(&state);
        let good = state.join("staging/v0.1.0/firmware.bin");
        assert!(validate_state_artifact_path(&state, &good).is_ok());
        assert!(validate_state_artifact_path(&state, Path::new("/etc/passwd")).is_err());
        assert!(validate_state_artifact_path(&state, &state.join("../escape.bin")).is_err());
    }

    fn fs_create_dir_all_for_test(p: &Path) {
        std::fs::create_dir_all(p).unwrap();
    }

    #[test]
    fn ureq_transport_never_follows_redirect_outside_allowlist() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        use std::sync::Arc;

        struct UreqTestRootsTransport(ureq::tls::Certificate<'static>);
        impl HttpTransport for UreqTestRootsTransport {
            fn get_raw(
                &self,
                url: &str,
                headers: &[(&str, &str)],
                timeout: Duration,
            ) -> Result<RawHttpResponse, HttpError> {
                let tls = ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::new_with_certs(&[self.0.to_owned()]))
                    .build();
                let agent: ureq::Agent = UreqHttpTransport::base_config_builder(timeout)
                    .tls_config(tls)
                    .build()
                    .into();
                UreqHttpTransport::call_agent(&agent, url, headers)
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let cert_path = tmp.path().join("cert.pem");
        let key_path = tmp.path().join("key.pem");
        let gen_status = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                key_path.to_str().unwrap(),
                "-out",
                cert_path.to_str().unwrap(),
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
                "-addext",
                "basicConstraints=CA:FALSE",
                "-addext",
                "keyUsage=digitalSignature,keyEncipherment",
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-addext",
                "subjectAltName=DNS:localhost,IP:127.0.0.1",
            ])
            .output()
            .expect("openssl required for loopback TLS redirect test");
        assert!(gen_status.status.success());

        let cert_pem = std::fs::read(&cert_path).unwrap();
        let key_pem = std::fs::read(&key_path).unwrap();
        let ureq_cert = ureq::tls::Certificate::from_pem(&cert_pem)
            .unwrap()
            .to_owned();
        let ureq_key = ureq::tls::PrivateKey::from_pem(&key_pem).unwrap();

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![rustls::pki_types::CertificateDer::from(
                        ureq_cert.der().to_vec(),
                    )],
                    rustls::pki_types::PrivateKeyDer::Pkcs8(
                        rustls::pki_types::PrivatePkcs8KeyDer::from(ureq_key.der().to_vec()),
                    ),
                )
                .unwrap(),
        );

        let evil_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let evil_port = evil_listener.local_addr().unwrap().port();
        let evil_hits = Arc::new(AtomicUsize::new(0));
        let evil_hits_bg = evil_hits.clone();
        let evil_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let evil_stop_bg = evil_stop.clone();
        evil_listener.set_nonblocking(true).unwrap();
        let evil_handle = std::thread::spawn(move || {
            while !evil_stop_bg.load(AtomicOrdering::SeqCst) {
                match evil_listener.accept() {
                    Ok((_s, _)) => {
                        evil_hits_bg.fetch_add(1, AtomicOrdering::SeqCst);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let good_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let good_port = good_listener.local_addr().unwrap().port();
        let good_hits = Arc::new(AtomicUsize::new(0));
        let good_hits_bg = good_hits.clone();
        let server_cfg_bg = server_cfg.clone();
        let good_handle = std::thread::spawn(move || {
            let (mut tcp, _) = good_listener.accept().unwrap();
            good_hits_bg.fetch_add(1, AtomicOrdering::SeqCst);
            let mut conn = rustls::ServerConnection::new(server_cfg_bg).unwrap();
            let mut tls_stream = rustls::Stream::new(&mut conn, &mut tcp);
            let mut req_buf = [0u8; 1024];
            let _ = tls_stream.read(&mut req_buf);
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: https://localhost:{evil_port}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = tls_stream.write_all(reply.as_bytes());
            let _ = tls_stream.flush();
        });

        let transport = UreqTestRootsTransport(ureq_cert);
        let allowed = vec!["127.0.0.1".to_string()];
        let err = http_get_checked(
            &transport,
            &format!("https://127.0.0.1:{good_port}/release"),
            &[],
            Some("secret-token"),
            &allowed,
            Duration::from_secs(5),
            4096,
        )
        .unwrap_err();

        evil_stop.store(true, AtomicOrdering::SeqCst);
        let _ = good_handle.join();
        let _ = evil_handle.join();

        assert!(
            matches!(err, HttpError::DisallowedUrl { ref url, .. } if url.contains("localhost")),
            "expected DisallowedUrl referencing localhost, got {err:?}"
        );
        assert_eq!(
            good_hits.load(AtomicOrdering::SeqCst),
            1,
            "initial allowed HTTPS server must be reached via real ureq"
        );
        assert_eq!(
            evil_hits.load(AtomicOrdering::SeqCst),
            0,
            "ureq MUST NOT auto-follow the 302 redirect to disallowed localhost"
        );
    }

    #[test]
    fn streaming_size_limit_aborts_while_reading_without_draining_stream() {
        use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
        use std::sync::Arc;

        struct ChunkedEndlessReader {
            pulled: Arc<AtomicU64>,
            panic_after: u64,
        }

        impl Read for ChunkedEndlessReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(2048);
                let total = self.pulled.fetch_add(n as u64, AtomicOrdering::SeqCst) + n as u64;
                assert!(
                    total <= self.panic_after,
                    "read_bounded drained too far: {total} > {}",
                    self.panic_after
                );
                buf[..n].fill(0xAB);
                Ok(n)
            }
        }

        struct EndlessStreamTransport {
            pulled: Arc<AtomicU64>,
            panic_after: u64,
        }

        impl HttpTransport for EndlessStreamTransport {
            fn get_raw(
                &self,
                _url: &str,
                _headers: &[(&str, &str)],
                _timeout: Duration,
            ) -> Result<RawHttpResponse, HttpError> {
                Ok(RawHttpResponse {
                    status: 200,
                    etag: None,
                    location: None,
                    body: Box::new(ChunkedEndlessReader {
                        pulled: self.pulled.clone(),
                        panic_after: self.panic_after,
                    }),
                })
            }
        }

        let pulled = Arc::new(AtomicU64::new(0));
        let max_bytes = 5000u64;
        let transport = EndlessStreamTransport {
            pulled: pulled.clone(),
            panic_after: max_bytes + 4096,
        };
        let hosts = default_hosts();

        let err = http_get_checked(
            &transport,
            "https://github.com/endless.bin",
            &[],
            None,
            &hosts,
            Duration::from_secs(5),
            max_bytes,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            HttpError::SizeLimitExceeded { max_bytes: 5000 }
        ));
        assert_eq!(pulled.load(AtomicOrdering::SeqCst), 6144);
    }
}
