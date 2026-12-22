//! Talking to a model. The rest of the program does not know which one it is.

mod chat;
mod responses;
mod sse;

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::{Response, StatusCode, Url};
use serde_json::{Value, json};

/// Which requests the service understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// Responses API: the ChatGPT sign-in works only with it.
    Responses,
    /// Chat Completions: every compatible service has it.
    Chat,
}

/// Where to send a request. Has no `Debug`, so the key cannot get into a log.
#[derive(Clone)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub base: String,
    pub key: Option<String>,
    pub model: String,
}

impl Endpoint {
    /// Reasoning and signatures make sense only to the model that wrote them.
    fn origin(&self) -> String {
        format!("{} {}", self.base, self.model)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
}

/// A tool as the model sees it. `parameters` is a JSON schema.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// JSON text, exactly as the model wrote it.
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    /// The same reply in the service's own form, with reasoning.
    native: Vec<Value>,
    origin: String,
}

impl Reply {
    /// For a reply that came from a saved dialog.
    pub fn from_text(text: &str) -> Self {
        Self { text: text.into(), calls: Vec::new(), native: Vec::new(), origin: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    User(String),
    Assistant(Reply),
    Tool {
        call: String,
        output: String,
        /// `data:image/jpeg;base64,…`
        picture: Option<String>,
    },
}

pub struct Request<'a> {
    pub instructions: &'a str,
    pub history: &'a [Message],
    pub tools: &'a [ToolSpec],
}

/// The model answers but cannot use tools, so it can only talk.
#[derive(Debug)]
pub struct NoTools;

impl fmt::Display for NoTools {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Эта модель не умеет пользоваться инструментами")
    }
}

impl std::error::Error for NoTools {}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            // A local model can load from the disk for minutes before the first word.
            .read_timeout(Duration::from_secs(300))
            // A redirect could carry the key to another site.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http })
    }

    /// Connects in advance, so the next request does not wait for it. The key is not sent.
    pub async fn prepare(&self, base: &str) {
        if let Ok(reply) = self.http.get(format!("{base}/models")).timeout(Duration::from_secs(15)).send().await {
            // The connection is used again only after everything is read.
            let _ = reply.bytes().await;
        }
    }

    /// Streams the text of one reply to `on_text` and returns the whole reply.
    pub async fn respond(&self, to: &Endpoint, request: &Request<'_>, on_text: &mut impl FnMut(&str)) -> Result<Reply> {
        match to.protocol {
            Protocol::Responses => responses::respond(self, to, request, on_text).await,
            Protocol::Chat => chat::respond(self, to, request, on_text).await,
        }
    }

    pub async fn models(&self, to: &Endpoint) -> Result<Vec<Model>> {
        let response =
            self.send(to, self.http.get(format!("{}/models", to.base)).timeout(Duration::from_secs(30))).await?;
        let body: Value = response.json().await.context("Сервис вернул непонятный список моделей. Проверь адрес")?;
        match to.protocol {
            Protocol::Responses => responses::models(&body),
            Protocol::Chat => chat::models(&body),
        }
    }

    /// The list of models and the address that works: people often leave out `/v1`.
    pub async fn connect(&self, to: &Endpoint) -> Result<(String, Vec<Model>)> {
        let first = self.models(to).await;
        if first.is_ok() || to.base.ends_with("/v1") || to.protocol == Protocol::Responses {
            return first.map(|models| (to.base.clone(), models));
        }
        let guess = Endpoint { base: format!("{}/v1", to.base), ..to.clone() };
        match self.models(&guess).await {
            Ok(models) => Ok((guess.base, models)),
            // The answer for the address the user typed is clearer.
            Err(_) => first.map(|models| (to.base.clone(), models)),
        }
    }

    async fn post(&self, to: &Endpoint, path: &str, body: &Value) -> Result<Response> {
        self.send(to, self.http.post(format!("{}/{path}", to.base)).json(body)).await
    }

    async fn send(&self, to: &Endpoint, mut request: reqwest::RequestBuilder) -> Result<Response> {
        if let Some(key) = &to.key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|error| anyhow::anyhow!(unreachable(&to.base, &error)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        let body = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        Err(explain(to, status, &body))
    }
}

/// Turns what people paste into a base address.
pub fn clean_base(typed: &str) -> Result<String> {
    let typed = typed.trim().trim_end_matches('/');
    let typed = typed.strip_suffix("/chat/completions").or(typed.strip_suffix("/models")).unwrap_or(typed);
    if typed.is_empty() || typed.ends_with(':') {
        bail!("Укажи адрес сервиса");
    }
    let is_near = |host: &str| host == "localhost" || host.starts_with("127.") || host.starts_with("192.168.");
    let full = if typed.contains("://") {
        typed.to_owned()
    } else if is_near(typed.split([':', '/']).next().unwrap_or_default()) {
        format!("http://{typed}")
    } else {
        format!("https://{typed}")
    };
    let url = Url::parse(&full).ok().filter(|url| ["http", "https"].contains(&url.scheme()) && url.has_host());
    let Some(url) = url else { bail!("Это не похоже на адрес: {typed}") };
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
        bail!("Ключ вводится в отдельное поле, в адресе его быть не должно");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Plain http is fine only inside the computer or the home network.
pub fn exposes_key(base: &str) -> bool {
    let Ok(url) = Url::parse(base) else { return false };
    let local = match url.host_str().unwrap_or_default().trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Err(_) => url.host_str() == Some("localhost"),
    };
    url.scheme() == "http" && !local
}

fn unreachable(base: &str, error: &reqwest::Error) -> String {
    let place = Url::parse(base).ok();
    let host = place.as_ref().and_then(Url::host_str).unwrap_or(base);
    if error.is_timeout() {
        return format!("{host} не ответил вовремя");
    }
    if error.is_connect() {
        return if ["localhost", "127.0.0.1", "[::1]"].contains(&host) {
            format!("По адресу {base} никто не отвечает. Запущена ли там программа с моделью?")
        } else {
            format!("Не удалось подключиться к {host}. Проверь адрес и интернет")
        };
    }
    format!("Связь с {host} прервалась")
}

/// Speaks about the cause and adds what the service said, without the key.
fn explain(to: &Endpoint, status: StatusCode, body: &Value) -> anyhow::Error {
    let (code, message) = details(to, body);
    match code.as_str() {
        "subscription_sharing_usage_limit_exceeded" => {
            return anyhow::anyhow!(
                "Лимит ChatGPT для приложения закончился. Проверь: https://chatgpt.com/settings/usage"
            );
        }
        "subscription_sharing_user_not_eligible" => {
            return anyhow::anyhow!("Твой тариф или аккаунт ChatGPT не разрешает доступ из приложений");
        }
        _ => {}
    }
    let lower = message.to_lowercase();
    let about_tools = ["support tool", "tool use", "tools is not", "tool choice", "function calling"];
    if [400, 404, 422, 501].contains(&status.as_u16()) && about_tools.iter().any(|words| lower.contains(words)) {
        return NoTools.into();
    }
    let cause = match status.as_u16() {
        300..=399 => "Сервис перенаправляет на другой адрес. Укажи его точно",
        401 if to.protocol == Protocol::Responses => "Вход в ChatGPT больше не действует, войди заново",
        401 if to.key.is_none() => "Сервису нужен ключ API",
        401 => "Сервис не принял ключ API",
        402 => "На счёте у сервиса закончились деньги",
        403 => "Сервис запретил доступ",
        404 => "Такого адреса или модели у сервиса нет",
        413 => "Разговор слишком длинный для этой модели, начни новый",
        429 => "Слишком много запросов или закончился лимит",
        500..=599 => "У сервиса неполадки, попробуй позже",
        _ => "Сервис отклонил запрос",
    };
    let status = status.as_u16();
    if message.is_empty() {
        anyhow::anyhow!("{cause} (HTTP {status})")
    } else {
        anyhow::anyhow!("{cause} (HTTP {status}): {message}")
    }
}

/// The code and the message of an error, in any of the common forms.
fn details(to: &Endpoint, body: &Value) -> (String, String) {
    let error = if body["error"].is_object() { &body["error"] } else { body };
    let code = error["code"].as_str().or(body["error"].as_str()).unwrap_or_default();
    // OpenRouter puts the words of the real provider deeper.
    let message = error["metadata"]["raw"]
        .as_str()
        .or(error["message"].as_str())
        .or(body["detail"].as_str())
        .or(body["error"].as_str())
        .unwrap_or_default();
    // Some services repeat the key in the error.
    let message = match &to.key {
        Some(key) if !key.is_empty() => message.replace(key.as_str(), "•••"),
        _ => message.to_owned(),
    };
    (code.to_owned(), crate::safety::clean(&message, 300))
}

/// A mistake inside a stream that began well.
fn broken(to: &Endpoint, body: &Value) -> anyhow::Error {
    let (code, message) = details(to, body);
    let known = explain(to, StatusCode::OK, body);
    if code.starts_with("subscription_sharing") {
        return known;
    }
    anyhow::anyhow!("Сервис прервал ответ: {}", if message.is_empty() { "причина не указана" } else { &message })
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// What the server got: the head in lower case and the body.
    pub type Seen = Vec<(String, Value)>;

    /// Answers each connection with the next reply and returns the requests.
    pub async fn serve(replies: Vec<(u16, String)>) -> (String, tokio::task::JoinHandle<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let (head, sent) = loop {
                    let mut buffer = [0; 4096];
                    let n = socket.read(&mut buffer).await.unwrap();
                    raw.extend_from_slice(&buffer[..n]);
                    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&raw[..end]).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .map_or(0, |v| v.parse::<usize>().unwrap());
                    if raw.len() >= end + 4 + length {
                        break (head, serde_json::from_slice(&raw[end + 4..]).unwrap_or_default());
                    }
                };
                requests.push((head, sent));
                let kind = if body.starts_with('{') { "application/json" } else { "text/event-stream" };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            requests
        });
        (base, task)
    }

    pub fn events(events: &[Value]) -> String {
        events.iter().map(|e| format!("data: {e}\n\n")).collect()
    }

    pub fn endpoint(protocol: Protocol, base: &str) -> Endpoint {
        Endpoint { protocol, base: base.into(), key: Some("test-key".into()), model: "m".into() }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{endpoint, serve};
    use super::*;

    #[test]
    fn understands_pasted_addresses() {
        for (typed, base) in [
            (" https://api.deepseek.com/ ", "https://api.deepseek.com"),
            ("https://openrouter.ai/api/v1/chat/completions", "https://openrouter.ai/api/v1"),
            ("localhost:11434/v1/", "http://localhost:11434/v1"),
            ("192.168.0.5:1234", "http://192.168.0.5:1234"),
            ("api.openai.com/v1/models", "https://api.openai.com/v1"),
        ] {
            assert_eq!(clean_base(typed).unwrap(), base);
        }
        for typed in ["", "ftp://a.b", "https://key@a.b/v1", "https://a.b/v1?key=1", "https://"] {
            assert!(clean_base(typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn knows_when_a_key_would_travel_in_the_open() {
        assert!(exposes_key("http://example.com/v1"));
        for base in ["https://example.com/v1", "http://localhost:1/v1", "http://192.168.1.2:1", "http://[::1]:1"] {
            assert!(!exposes_key(base), "{base}");
        }
    }

    #[tokio::test]
    async fn finds_the_forgotten_v1() {
        let list = json!({"data":[{"id":"b"},{"id":"a"}]}).to_string();
        let (base, server) = serve(vec![(404, "{}".into()), (200, list)]).await;
        let (found, models) = Client::new().unwrap().connect(&endpoint(Protocol::Chat, &base)).await.unwrap();
        assert_eq!(found, format!("{base}/v1"));
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(server.await.unwrap()[1].0.starts_with("get /v1/models"));
    }

    #[tokio::test]
    async fn explains_errors_without_the_key() {
        let body = json!({"error":{"message":"Incorrect API key provided: test-key","code":"invalid_api_key"}});
        let (base, _server) = serve(vec![(401, body.to_string())]).await;
        let error = Client::new().unwrap().models(&endpoint(Protocol::Chat, &base)).await.unwrap_err().to_string();
        assert!(error.contains("не принял ключ") && error.contains("•••") && !error.contains("test-key"), "{error}");

        let nobody = endpoint(Protocol::Chat, "http://127.0.0.1:1/v1");
        let error = Client::new().unwrap().models(&nobody).await.unwrap_err().to_string();
        assert!(error.contains("никто не отвечает"), "{error}");
    }
}
