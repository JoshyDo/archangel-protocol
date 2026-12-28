//! Google sign-in and device control. The reverse proxy terminates HTTPS.
use crate::{
    credentials::Credentials,
    http, now,
    service::{Service, text},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use chacha20poly1305::aead::{OsRng, rand_core::RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, Server};
use url::Url;

const CALLBACK: &str = "http://127.0.0.1:47632/google";
const LIMIT: u64 = 512_000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    pub secret: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Owner {
    pub sub: String,
    pub email: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Host {
    pub url: String,
    pub client: Client,
    pub owner: Owner,
    pub sessions: BTreeMap<String, i64>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Remote {
    pub url: String,
    pub email: String,
    pub token: String,
}

fn random() -> String {
    let mut b = [0; 32];
    OsRng.fill_bytes(&mut b);
    BASE64.encode(b)
}
fn digest(data: &str) -> String {
    BASE64.encode(Sha256::digest(data.as_bytes()))
}
fn valid(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn origin(url: &str) -> Result<String> {
    let u = Url::parse(url).context("Enter the HTTPS host address")?;
    let base = u.origin().ascii_serialization();
    ensure!(
        u.scheme() == "https" && u.as_str() == format!("{base}/"),
        "Enter the HTTPS host address without a path"
    );
    Ok(base)
}
fn listen(port: u16) -> Result<Server> {
    Server::http(("127.0.0.1", port))
        .map_err(|_| anyhow::anyhow!("Could not listen on local port {port}"))
}
fn reply(req: Request, status: u16, body: String, mime: &str) {
    let _ = req.respond(
        Response::from_string(body)
            .with_status_code(status)
            .with_header(Header::from_bytes("Content-Type", mime).unwrap())
            .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap()),
    );
}

fn authorize(id: &str) -> Result<Value> {
    ensure!(
        id.strip_suffix(".apps.googleusercontent.com")
            .is_some_and(|p| !p.is_empty()
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))),
        "Check the Google client ID"
    );
    let (state, verifier) = (random(), random());
    let mut url = Url::parse("https://accounts.google.com/o/oauth2/v2/auth")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", id),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        ("scope", "openid email"),
        ("prompt", "select_account"),
        ("state", &state),
        ("code_challenge_method", "S256"),
        ("code_challenge", &digest(&verifier)),
    ]);
    let server = listen(47632)?;
    crate::process::open_link(url.as_str()).context("Could not open the sign-in page")?;
    let code = callback(&server, &state, Duration::from_secs(180))?;
    Ok(json!({"code":code,"verifier":verifier}))
}
fn callback(server: &Server, state: &str, timeout: Duration) -> Result<String> {
    let start = Instant::now();
    while let Some(left) = timeout.checked_sub(start.elapsed()) {
        let Some(req) = server.recv_timeout(left)? else {
            break;
        };
        let url = Url::parse(&format!("http://127.0.0.1{}", req.url()))?;
        let param = |k: &str| {
            url.query_pairs()
                .find(|p| p.0 == k)
                .map(|p| p.1.into_owned())
        };
        if req.method() != &Method::Get
            || url.path() != "/google"
            || param("state").as_deref() != Some(state)
        {
            reply(req, 400, String::new(), "text/plain");
            continue;
        }
        reply(
            req,
            200,
            "You can close this window. Check Archangel Protocol for the result.".into(),
            "text/plain; charset=utf-8",
        );
        return param("code")
            .filter(|c| !c.is_empty())
            .context("Google sign-in canceled");
    }
    bail!("Google sign-in expired")
}
fn identify(client: &Client, proof: &Value) -> Result<Owner> {
    let code = text(proof, "code")?;
    let verifier = text(proof, "verifier")?;
    ensure!(!code.is_empty() && valid(verifier), "Invalid sign-in");
    let http = http(15)?;
    let res = http
        .post("https://oauth2.googleapis.com/token")
        .form(&[
            ("code", code),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
            ("redirect_uri", CALLBACK),
            ("code_verifier", verifier),
            ("grant_type", "authorization_code"),
        ])
        .send()?;
    ensure!(
        res.status().is_success(),
        "Google sign-in failed. Check the OAuth client and redirect URI."
    );
    let token: Value = res.json()?;
    let user: Value = http
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(text(&token, "access_token")?)
        .send()?
        .error_for_status()?
        .json()?;
    let owner: Owner =
        serde_json::from_value(user.clone()).context("Could not verify Google account")?;
    ensure!(
        !owner.sub.is_empty() && !owner.email.is_empty() && user["email_verified"] == true,
        "Google account is unverified"
    );
    Ok(owner)
}

fn send(url: &str, path: &str, data: &Value, token: &str) -> Result<Value> {
    let timeout = if path == "/info" || data["action"] == "state" {
        8
    } else {
        60
    };
    let mut req = http(timeout)?
        .post(format!("{}{path}", origin(url)?))
        .json(data);
    if !token.is_empty() {
        req = req.bearer_auth(token);
    }
    let response = req
        .send()
        .context("Host unreachable. Check the HTTPS URL and your connection.")?;
    ensure!(
        response.status().is_success(),
        "Host returned HTTP {}",
        response.status()
    );
    let mut v: Value = response.json()?;
    if let Some(msg) = v["error"].as_str() {
        bail!("{msg}");
    }
    ensure!(v.get("value").is_some(), "Invalid host response");
    Ok(v["value"].take())
}
impl Remote {
    pub fn connect(url: &str) -> Result<Self> {
        let url = origin(url)?;
        let info = send(&url, "/info", &json!({}), "")?;
        let proof = authorize(text(&info, "id")?)?;
        let result = send(&url, "/login", &proof, "")?;
        let token = text(&result, "token")?.to_owned();
        let email = text(&result, "email")?.to_owned();
        ensure!(valid(&token) && !email.is_empty(), "Sign-in failed");
        Ok(Self { url, email, token })
    }
    pub fn logout(&self) {
        if !self.token.is_empty() {
            let _ = send(&self.url, "/logout", &json!({}), &self.token);
        }
    }
    pub fn call(&self, act: &str, b: &Value) -> Result<Value> {
        let result = if self.token.is_empty() {
            Err(anyhow::anyhow!("Sign in with Google to control the host."))
        } else {
            send(
                &self.url,
                "/call",
                &json!({"action":act,"body":b}),
                &self.token,
            )
        };
        if act != "state" {
            return result;
        }
        let mut v = result
            .and_then(|v| {
                ensure!(
                    v["flows"].is_array() && v["events"].is_array(),
                    "Invalid host response"
                );
                Ok(v)
            })
            .unwrap_or_else(
                |e| json!({"flows":[],"events":[],"models":[],"system":{},"offline":e.to_string()}),
            );
        v["account"] = json!({"role":"remote","url":self.url,"email":self.email});
        Ok(v)
    }
}
impl Host {
    pub fn register(b: &Value) -> Result<Self> {
        let url = origin(text(b, "url")?)?;
        let client = Client {
            id: text(b, "id")?.trim().to_owned(),
            secret: text(b, "secret")?.trim().to_owned(),
        };
        ensure!(!client.secret.is_empty(), "Missing client secret");
        let owner = identify(&client, &authorize(&client.id)?)?;
        Ok(Self {
            url,
            client,
            owner,
            sessions: BTreeMap::new(),
        })
    }
}

fn allowed(act: &str) -> bool {
    matches!(
        act,
        "state"
            | "detail"
            | "patch"
            | "repositories"
            | "create"
            | "save"
            | "start"
            | "drain"
            | "stop"
            | "remove"
            | "scan"
            | "kill"
            | "recheck"
            | "merge"
            | "post"
            | "push"
            | "open"
            | "fix"
            | "nofix"
            | "pick"
            | "skip"
            | "addTask"
            | "editTask"
            | "removeTask"
    )
}
struct Gateway {
    active: AtomicBool,
    instance: String,
    client: Client,
    credentials: Arc<Credentials>,
    service: Arc<Service>,
}
impl Gateway {
    fn login(&self, user: Owner) -> Result<Value> {
        self.credentials.save(|cfg| {
            let host = cfg.host.as_mut().context("Hosting stopped")?;
            ensure!(
                self.active.load(Ordering::Acquire) && host.owner.sub == user.sub,
                "Different Google account"
            );
            let token = random();
            host.sessions.retain(|_, until| *until > now());
            host.sessions
                .insert(digest(&token), now() + 30 * 86_400_000);
            Ok(json!({"token":token,"email":user.email}))
        })
    }
    fn request(&self, path: &str, auth: &str, data: &Value) -> Result<Value> {
        ensure!(self.active.load(Ordering::Acquire), "Hosting stopped");
        if path == "/info" {
            return Ok(json!({"id":self.client.id,"instance":self.instance}));
        }
        if path == "/login" {
            ensure!(
                self.credentials.read(|c| c.host.is_some()),
                "Hosting not ready"
            );
            return self.login(identify(&self.client, data)?);
        }
        let key = digest(auth);
        ensure!(
            valid(auth)
                && self.credentials.read(|c| c
                    .host
                    .as_ref()
                    .and_then(|h| h.sessions.get(&key))
                    .is_some_and(|until| *until > now())),
            "Sign in with Google again"
        );
        if path == "/logout" {
            return self.credentials.save(|c| {
                c.host
                    .as_mut()
                    .context("Hosting stopped")?
                    .sessions
                    .remove(&key);
                Ok(Value::Null)
            });
        }
        let act = text(data, "action")?;
        ensure!(
            path == "/call" && allowed(act),
            "Available only on the host"
        );
        self.service.call(act, &data["body"])
    }
    fn handle(&self, mut req: Request) {
        let mime = "application/json";
        let header = |name: &'static str| {
            req.headers()
                .iter()
                .find(|h| h.field.equiv(name))
                .map(|h| h.value.as_str())
        };
        if req.method() != &Method::Post
            || header("Origin").is_some()
            || header("Content-Type") != Some(mime)
        {
            reply(req, 403, String::new(), mime);
            return;
        }
        if req.body_length().is_some_and(|n| n as u64 > LIMIT) {
            reply(req, 413, String::new(), mime);
            return;
        }
        let auth = header("Authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("")
            .to_owned();
        let mut buf = Vec::new();
        if req
            .as_reader()
            .take(LIMIT + 1)
            .read_to_end(&mut buf)
            .is_err()
            || buf.len() as u64 > LIMIT
        {
            reply(req, 400, String::new(), mime);
            return;
        }
        let Ok(data) = serde_json::from_slice::<Value>(&buf) else {
            reply(req, 400, String::new(), mime);
            return;
        };
        let result = match self.request(req.url(), &auth, &data) {
            Ok(value) => json!({"value":value}),
            Err(e) => json!({"error":e.to_string()}),
        };
        reply(req, 200, result.to_string(), mime);
    }
}
pub struct Sharing {
    gateway: Arc<Gateway>,
    server: Arc<Server>,
}
impl Sharing {
    pub fn start(
        host: &Host,
        credentials: Arc<Credentials>,
        service: Arc<Service>,
        verify: bool,
    ) -> Result<Self> {
        let gateway = Arc::new(Gateway {
            client: host.client.clone(),
            instance: random(),
            active: AtomicBool::new(true),
            credentials,
            service,
        });
        let sharing = Self::serve(gateway, listen(47631)?)?;
        if verify {
            let info = send(&host.url, "/info", &json!({}), "")?;
            ensure!(
                info["instance"] == sharing.gateway.instance,
                "A different host responded at this address"
            );
        }
        Ok(sharing)
    }
    fn serve(gateway: Arc<Gateway>, server: Server) -> Result<Self> {
        let share = Self {
            gateway,
            server: Arc::new(server),
        };
        for _ in 0..4 {
            let g = share.gateway.clone();
            let server = share.server.clone();
            thread::Builder::new()
                .name("device".into())
                .spawn(move || {
                    while g.active.load(Ordering::Acquire) {
                        match server.recv_timeout(Duration::from_secs(1)) {
                            Ok(Some(req)) => g.handle(req),
                            Ok(None) => continue,
                            Err(_) => break,
                        }
                    }
                })?;
        }
        Ok(share)
    }
}
impl Drop for Sharing {
    fn drop(&mut self) {
        self.gateway.active.store(false, Ordering::Release);
        for _ in 0..4 {
            self.server.unblock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_clients_share_the_same_tasks_and_log_out_independently() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let device = crate::device::Device::open(dir.path())?;
        let service = device.service.clone().unwrap();
        let flow = crate::model::Flow::new("one", crate::model::Source::Tasks, "fixture/demo");
        service.engine.state().db.save(&flow)?;
        let owner = Owner {
            sub: "owner".into(),
            email: "local@example.org".into(),
        };
        let client = Client {
            id: "local".into(),
            secret: "fixture".into(),
        };
        let credentials = Credentials::fixture(dir.path());
        credentials.save(|cfg| {
            cfg.host = Some(Host {
                url: "https://example.org".into(),
                client: client.clone(),
                owner: owner.clone(),
                sessions: BTreeMap::new(),
            });
            Ok(())
        })?;
        let gateway = Arc::new(Gateway {
            active: AtomicBool::new(true),
            instance: random(),
            client,
            credentials,
            service,
        });
        let server = listen(0)?;
        let url = format!("http://{}/call", server.server_addr().to_ip().unwrap());
        let sharing = Sharing::serve(gateway.clone(), server)?;
        let a = gateway.login(owner.clone())?;
        let b = gateway.login(owner)?;
        let (a, b) = (text(&a, "token")?, text(&b, "token")?);
        let call = |token, body: Value| -> Result<Value> {
            Ok(http(3)?
                .post(&url)
                .bearer_auth(token)
                .json(&body)
                .send()?
                .error_for_status()?
                .json()?)
        };
        let state = json!({"action":"state","body":{}});
        let add = json!({"action":"addTask","body":{"flow":"one","title":"Shared task","body":"Details"}});
        assert_eq!(call(a, add)?, json!({"value":null}));
        assert_eq!(
            call(b, state.clone())?["value"]["flows"][0]["items"][0]["title"],
            "Shared task"
        );
        gateway.request("/logout", a, &Value::Null)?;
        assert!(call(a, state.clone())?["error"].is_string());
        assert!(call(b, state.clone())?["value"]["flows"].is_array());
        drop(sharing);
        assert!(gateway.request("/call", b, &state).is_err());
        Ok(())
    }

    #[test]
    fn only_a_bare_https_origin_is_accepted() {
        assert_eq!(
            origin("https://example.org:8443/").unwrap(),
            "https://example.org:8443"
        );
        for s in [
            "http://localhost",
            "https://me@example.org",
            "https://example.org/a",
            "https://example.org?x",
            "file:///tmp",
        ] {
            assert!(origin(s).is_err());
        }
        for s in [
            "providerKey",
            "setting",
            "join",
            "enable",
            "local",
            "autoUpdate",
            "openExternal",
            "__proto__",
        ] {
            assert!(!allowed(s));
        }
    }
    #[test]
    fn callback_checks_state_and_path() -> Result<()> {
        let s = listen(0)?;
        let url = format!("http://{}", s.server_addr().to_ip().unwrap());
        let t = thread::spawn(move || callback(&s, "expected", Duration::from_secs(5)));
        for (path, status) in [
            ("/google?state=wrong&code=a", 400),
            ("/bad?state=expected", 400),
            ("/google?state=expected&code=b", 200),
        ] {
            assert_eq!(
                http(2)?.get(format!("{url}{path}")).send()?.status(),
                status
            );
        }
        assert_eq!(t.join().unwrap()?, "b");
        Ok(())
    }
}
