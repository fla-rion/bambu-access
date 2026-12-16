//! "Sign in with Thingiverse" through the browser — implicit OAuth flow.
//!
//! Adapted from TV-Blind (https://github.com/garo-pro/tvb), MIT licence.
//! Uses port 47824 (one above TV-Blind's 47823) so both apps can coexist.
//!
//! The client ID must be set at build time via BAMBU_ACCESS_THINGIVERSE_CLIENT_ID.
//! Without it, only manual token paste is available.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::api::{ApiError, Client};
use crate::engine::i18n::tr;
use crate::trf;

pub const CALLBACK_PORT: u16 = 47824;
const AUTHORIZE_URL: &str = "https://www.thingiverse.com/login/oauth/authorize";
const TOKENINFO_URL: &str = "https://www.thingiverse.com/login/oauth/tokeninfo";

/// Baked in at build time (`BAMBU_ACCESS_THINGIVERSE_CLIENT_ID` env var).
/// If `None`, only manual token paste is available.
pub fn client_id() -> Option<&'static str> {
    option_env!("BAMBU_ACCESS_THINGIVERSE_CLIENT_ID").map(str::trim).filter(|s| !s.is_empty())
}

pub fn redirect_uri() -> String {
    format!("http://127.0.0.1:{CALLBACK_PORT}/callback")
}

#[derive(Debug)]
pub enum SignInError {
    NotConfigured,
    PortInUse(io::Error),
    Browser(String),
    TimedOut,
    Canceled,
    Denied(String),
    WrongApp,
    Api(ApiError),
}

/// In the language that is set, like every other text a screen reader speaks.
impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NotConfigured => tr(
                "Die Anmeldung im Browser ist in dieser Ausgabe nicht eingerichtet. Füge deinen API-Token selbst ein.",
                "Browser sign-in is not set up in this build. Paste your API token yourself.",
            )
            .into(),
            Self::PortInUse(e) => trf!("Port {} ist belegt: {}", "Port {} is in use: {}", CALLBACK_PORT, e),
            Self::Browser(e) => trf!("Der Browser lässt sich nicht öffnen: {}", "The browser cannot be opened: {}", e),
            Self::TimedOut => tr("Zeitüberschreitung. Versuche es erneut.", "Timed out. Try again.").into(),
            Self::Canceled => tr("Abgebrochen.", "Cancelled.").into(),
            Self::Denied(e) => trf!("Zugriff wurde nicht gewährt: {}", "Access was not granted: {}", e),
            Self::WrongApp => tr("Der Token gehört zu einer anderen App.", "The token belongs to another app.").into(),
            Self::Api(e) => trf!("Der Token lässt sich nicht prüfen: {}", "The token cannot be checked: {}", e),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for SignInError {}

impl From<ApiError> for SignInError {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

pub struct SignedIn {
    pub token: String,
    pub user_name: Option<String>,
}

/// Full OAuth flow. Blocks; call from a worker thread.
pub fn sign_in(cancel: &AtomicBool, timeout: Duration) -> Result<SignedIn, SignInError> {
    let client_id = client_id().ok_or(SignInError::NotConfigured)?;
    let listener = bind_with_retry()?;
    listener.set_nonblocking(true).map_err(SignInError::PortInUse)?;

    let state = random_state().ok_or_else(|| SignInError::Browser("no random numbers".into()))?;
    let url = format!(
        "{AUTHORIZE_URL}?client_id={}&redirect_uri={}&response_type=token&state={state}",
        encode(client_id),
        encode(&redirect_uri()),
    );
    // Open browser — platform-specific
    open_browser(&url)?;

    let token = wait_for_token(&listener, &state, cancel, timeout)?;
    drop(listener);
    check_audience(&token, client_id)?;
    let user_name = Client::new(token.clone()).me().ok().and_then(|u| u.display_name());
    Ok(SignedIn { token, user_name })
}

fn open_browser(url: &str) -> Result<(), SignInError> {
    if crate::platform::shell_open(url, "") { Ok(()) } else { Err(SignInError::Browser(url.into())) }
}

fn bind_with_retry() -> Result<TcpListener, SignInError> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match TcpListener::bind(("127.0.0.1", CALLBACK_PORT)) {
            Ok(l) => return Ok(l),
            Err(e) if Instant::now() >= deadline => return Err(SignInError::PortInUse(e)),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn wait_for_token(
    listener: &TcpListener,
    state: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String, SignInError> {
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::SeqCst) { return Err(SignInError::Canceled); }
        if Instant::now() >= deadline { return Err(SignInError::TimedOut); }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Ok(Some(r)) = handle(stream, state) { return r; }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(100)),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

struct Request { method: String, path: String, query: String, body: String }

fn read_request(stream: &TcpStream) -> io::Result<Request> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.take(16 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (path, query) = (path.to_string(), query.to_string());
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() { break; }
        if let Some((k, v)) = header.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0).min(8 * 1024);
            }
        }
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body)?;
    Ok(Request { method, path, query, body: String::from_utf8_lossy(&body).into_owned() })
}

fn handle(mut stream: TcpStream, state: &str) -> io::Result<Option<Result<String, SignInError>>> {
    let req = read_request(&stream)?;
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/callback") => {
            let q = parse_form(&req.query);
            if let Some(err) = get(&q, "error") {
                // any web page can send the browser here; only Thingiverse knows the state
                if get(&q, "state").is_some_and(|s| s != state) {
                    respond(&mut stream, 404, &page("Not found", "Nothing here."))?;
                    return Ok(None);
                }
                let why = get(&q, "error_description").unwrap_or(err).to_string();
                respond(&mut stream, 200, &page("Sign-in failed", &format!("{}. Return to Bambu Access.", escape_html(&why))))?;
                return Ok(Some(Err(SignInError::Denied(why))));
            }
            respond(&mut stream, 200, CALLBACK_PAGE)?;
            Ok(None)
        }
        ("POST", "/token") => {
            let f = parse_form(&req.body);
            // Without the state this may come from any web page that wants to slip in its
            // own token or to break off the sign-in: ignore it and keep waiting.
            if get(&f, "state") != Some(state) {
                respond_plain(&mut stream, "error")?;
                return Ok(None);
            }
            let outcome = match (get(&f, "access_token"), get(&f, "error")) {
                (_, Some(err)) => Err(SignInError::Denied(err.to_string())),
                (Some(t), _) => Ok(t.to_string()),
                (None, _) => Err(SignInError::Denied("no token in reply".into())),
            };
            let text = if outcome.is_ok() { "ok" } else { "error" };
            respond_plain(&mut stream, text)?;
            Ok(Some(outcome))
        }
        _ => { respond(&mut stream, 404, &page("Not found", "Nothing here."))?; Ok(None) }
    }
}

fn respond(stream: &mut TcpStream, status: u16, html: &str) -> io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{html}",
        html.len()
    )?;
    stream.flush()
}

fn respond_plain(stream: &mut TcpStream, text: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )?;
    stream.flush()
}

fn page(title: &str, message: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body><main><h1>{title}</h1><p>{message}</p></main></body></html>"
    )
}

const CALLBACK_PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Bambu Access sign-in</title></head>
<body><main><h1 id="msg" role="status">Finishing sign-in...</h1></main>
<script>
var frag = location.hash.replace(/^#/, "");
history.replaceState(null, "", "/callback");
var msg = document.getElementById("msg");
function done(text) { msg.textContent = text; document.title = text; }
if (!frag) {
  done("No token received. Return to Bambu Access and try again.");
} else {
  fetch("/token", { method: "POST", body: frag, headers: {"Content-Type": "application/x-www-form-urlencoded"} })
    .then(function(r) { return r.text(); })
    .then(function(t) {
      done(t === "ok" ? "Signed in. Close this tab and return to Bambu Access."
                      : "Sign-in failed. Return to Bambu Access and try again.");
    })
    .catch(function() { done("Could not reach Bambu Access. Is it still running?"); });
}
</script></body></html>"#;

fn check_audience(token: &str, client_id: &str) -> Result<(), SignInError> {
    let mut resp = super::api::agent(Some(Duration::from_secs(30)))
        .post(TOKENINFO_URL)
        .send_form([("access_token", token)])
        .map_err(ApiError::from)?;
    if super::api::is_challenge(&resp) { return Err(ApiError::Blocked.into()); }
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(ApiError::from)?;
    super::api::check_status(status, || text.clone())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| ApiError::Decode(e.to_string()))?;
    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
        return Err(SignInError::Denied(err.to_string()));
    }
    let audience = match v.get("audience") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if audience == client_id { Ok(()) } else { Err(SignInError::WrongApp) }
}

/// 128 bits from the random generator of the system; the state must not be guessable.
fn random_state() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => { let _ = write!(out, "%{b:02X}"); }
        }
    }
    out
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => { out.push(b); i += 2; }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Sends one request to `handle` and returns what it decided.
    fn ask(request: &str, state: &str) -> Option<Result<String, String>> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.write_all(request.as_bytes()).unwrap();
        let (server, _) = listener.accept().unwrap();
        handle(server, state).unwrap().map(|r| r.map_err(|e| format!("{e:?}")))
    }

    fn post(body: &str) -> String {
        format!("POST /token HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    }

    #[test]
    fn token_needs_the_state() {
        assert_eq!(ask(&post("access_token=abc&state=s1"), "s1"), Some(Ok("abc".into())));
        assert_eq!(ask(&post("access_token=evil"), "s1"), None, "no state");
        assert_eq!(ask(&post("access_token=evil&state=s2"), "s1"), None, "wrong state");
        assert_eq!(ask(&post("error=x"), "s1"), None, "foreign page breaks off");
        assert!(matches!(ask(&post("error=x&state=s1"), "s1"), Some(Err(_))));
        assert_eq!(ask("GET /callback?error=x&state=s2 HTTP/1.1\r\n\r\n", "s1"), None);
        assert!(matches!(ask("GET /callback?error=x HTTP/1.1\r\n\r\n", "s1"), Some(Err(_))));
    }

    #[test]
    fn states_differ_and_text_is_escaped() {
        let a = random_state().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, random_state().unwrap());
        assert_eq!(escape_html("<script>\"'&"), "&lt;script&gt;&quot;&#39;&amp;");
    }
}
