//! Chat Completions: OpenAI, OpenRouter, DeepSeek, Ollama, LM Studio and others.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::sse::Decoder;
use super::{Call, Client, Endpoint, Message, Model, Reply, Request, broken};

/// Reasoning that some services want back while tools are running.
const REASONING: [&str; 2] = ["reasoning_content", "reasoning_details"];

pub fn models(body: &Value) -> Result<Vec<Model>> {
    let list = body["data"].as_array().or(body["models"].as_array()).or(body.as_array());
    let list = list.context("Сервис вернул непонятный список моделей. Проверь адрес")?;
    let mut models: Vec<_> = list
        .iter()
        .filter_map(|model| {
            let id = model["id"].as_str().or(model["name"].as_str())?.to_owned();
            let name = model["name"].as_str().unwrap_or(&id).to_owned();
            Some(Model { id, name })
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

fn body(to: &Endpoint, request: &Request) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": request.instructions })];
    for message in request.history {
        messages.push(match message {
            Message::User(text) => json!({ "role": "user", "content": text }),
            Message::Assistant(reply) if reply.origin == to.origin() && !reply.native.is_empty() => {
                reply.native[0].clone()
            }
            Message::Assistant(reply) => said(&reply.text, reply.calls.iter().map(plain).collect()),
            Message::Tool { call, output, .. } => json!({ "role": "tool", "tool_call_id": call, "content": output }),
        });
    }
    // Here a tool can answer only with text, so the picture comes after all of the answers. It is always the newest.
    if let Some(Message::Tool { picture: Some(picture), .. }) = request.history.last() {
        messages.push(json!({ "role": "user", "content": [
            { "type": "text", "text": "Снимок окна из последнего инструмента." },
            { "type": "image_url", "image_url": { "url": picture } }
        ] }));
    }
    let mut body = json!({ "model": to.model, "messages": messages, "stream": true });
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|tool| {
            json!({
                "type": "function",
                "function": { "name": tool.name, "description": tool.description, "parameters": tool.parameters }
            })
        });
        body["tools"] = tools.collect();
    }
    body
}

fn plain(call: &Call) -> Value {
    json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": call.arguments } })
}

fn said(text: &str, calls: Vec<Value>) -> Value {
    let mut message = json!({ "role": "assistant", "content": text });
    if !calls.is_empty() {
        message["tool_calls"] = calls.into();
    }
    message
}

pub async fn respond(
    client: &Client,
    to: &Endpoint,
    request: &Request<'_>,
    on_text: &mut impl FnMut(&str),
) -> Result<Reply> {
    let mut response = client.post(to, "chat/completions", &body(to, request)).await?;
    let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let mut draft = Draft::default();
    // Some services ignore `stream` and answer with one piece.
    if kind.starts_with("application/json") {
        let mut whole: Value = response.json().await.context("Сервис вернул непонятный ответ")?;
        if whole["error"].is_object() {
            return Err(broken(to, &whole));
        }
        let mut choice = whole["choices"][0].take();
        draft.add(&choice["message"].take(), on_text);
        return draft.finish(to, choice["finish_reason"].as_str().or(Some("stop")), on_text);
    }
    if kind.starts_with("text/html") {
        bail!("По этому адресу открывается сайт, а не API. Проверь адрес сервиса");
    }
    let mut decoder = Decoder::default();
    let mut reason = None;
    while let Some(chunk) = response.chunk().await.context("Связь с моделью прервалась")? {
        for data in decoder.push(&chunk) {
            if data.trim() == "[DONE]" {
                return draft.finish(to, reason.as_deref().or(Some("stop")), on_text);
            }
            let Ok(event) = serde_json::from_str::<Value>(&data) else { continue };
            if !event["error"].is_null() {
                return Err(broken(to, &event));
            }
            let choice = &event["choices"][0];
            draft.add(&choice["delta"], on_text);
            if let Some(why) = choice["finish_reason"].as_str() {
                reason = Some(why.to_owned());
            }
        }
    }
    draft.finish(to, reason.as_deref(), on_text)
}

/// A reply put together from pieces.
#[derive(Default)]
struct Draft {
    text: String,
    calls: Vec<Value>,
    reasoning: serde_json::Map<String, Value>,
    thoughts: Thoughts,
}

impl Draft {
    fn add(&mut self, delta: &Value, on_text: &mut impl FnMut(&str)) {
        if let Some(text) = delta["content"].as_str() {
            let text = self.thoughts.hide(text);
            self.show(&text, on_text);
        }
        for name in REASONING {
            match (&delta[name], self.reasoning.get_mut(name)) {
                (Value::String(more), Some(Value::String(old))) => old.push_str(more),
                (Value::Array(more), Some(Value::Array(old))) => old.extend(more.iter().cloned()),
                (Value::Null, _) => {}
                (first, _) => {
                    self.reasoning.insert(name.into(), first.clone());
                }
            }
        }
        for part in delta["tool_calls"].as_array().into_iter().flatten() {
            self.add_call(part);
        }
    }

    fn show(&mut self, text: &str, on_text: &mut impl FnMut(&str)) {
        // Models like to begin with empty lines.
        let text = if self.text.is_empty() { text.trim_start() } else { text };
        if !text.is_empty() {
            self.text.push_str(text);
            on_text(text);
        }
    }

    fn add_call(&mut self, part: &Value) {
        let id = part["id"].as_str().filter(|id| !id.is_empty());
        let index = part["index"].as_u64().map(|index| index as usize);
        // Some services give every call the number 0 or no number at all.
        let same = |call: &Value| id.is_none_or(|id| call["id"] == id);
        let place = match index {
            Some(index) => self.calls.iter().rposition(|call| call["index"] == index && same(call)),
            None => self.calls.len().checked_sub(1).filter(|last| same(&self.calls[*last])),
        };
        let place = place.unwrap_or_else(|| {
            let id = id.map_or_else(|| format!("call_{:016x}", fastrand::u64(..)), str::to_owned);
            let function = json!({ "name": "", "arguments": "" });
            self.calls.push(json!({ "index": index, "id": id, "type": "function", "function": function }));
            self.calls.len() - 1
        });
        let call = &mut self.calls[place];
        // Google keeps the signature of the thought here and wants it back.
        if !part["extra_content"].is_null() {
            call["extra_content"] = part["extra_content"].clone();
        }
        for field in ["name", "arguments"] {
            let more = match &part["function"][field] {
                Value::String(text) => text.clone(),
                Value::Null => continue,
                object => object.to_string(),
            };
            let old = call["function"][field].as_str().unwrap_or_default();
            // The name comes whole, sometimes in every piece.
            call["function"][field] = if field == "name" {
                if more.is_empty() { old.into() } else { more.into() }
            } else {
                format!("{old}{more}").into()
            };
        }
    }

    fn finish(mut self, to: &Endpoint, reason: Option<&str>, on_text: &mut impl FnMut(&str)) -> Result<Reply> {
        let rest = self.thoughts.rest();
        self.show(&rest, on_text);
        match reason {
            None => bail!("Ответ модели оборвался"),
            Some("length") => bail!("Модель остановилась, не закончив ответ"),
            Some("content_filter") => bail!("Сервис не пропустил этот ответ"),
            Some(_) => {}
        }
        if self.text.is_empty() && self.calls.is_empty() {
            bail!("Модель вернула пустой ответ");
        }
        for call in &mut self.calls {
            call.as_object_mut().context("not a call")?.remove("index");
            if call["function"]["arguments"] == "" {
                call["function"]["arguments"] = "{}".into();
            }
        }
        let calls = self.calls.iter().map(|call| {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
            let function = &call["function"];
            Call { id: text(&call["id"]), name: text(&function["name"]), arguments: text(&function["arguments"]) }
        });
        let calls: Vec<_> = calls.collect();
        let mut native = said(&self.text, self.calls);
        // Without tools the reasoning is not needed, and old models refuse it.
        if !calls.is_empty() {
            for (name, value) in self.reasoning {
                native[name] = value;
            }
        }
        Ok(Reply { text: self.text, calls, native: vec![native], origin: to.origin() })
    }
}

/// Local models often think aloud between `<think>` and `</think>` at the start.
#[derive(Default)]
struct Thoughts {
    held: String,
    state: Thinking,
}

#[derive(Default, PartialEq)]
enum Thinking {
    #[default]
    Unknown,
    Inside,
    Over,
}

impl Thoughts {
    /// Returns what the user may see.
    fn hide(&mut self, text: &str) -> String {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        if self.state == Thinking::Over {
            return text.to_owned();
        }
        self.held.push_str(text);
        if self.state == Thinking::Unknown {
            let start = self.held.trim_start();
            if start.starts_with(OPEN) {
                self.state = Thinking::Inside;
            } else if !OPEN.starts_with(start) {
                self.state = Thinking::Over;
                return std::mem::take(&mut self.held);
            }
        }
        match self.held.find(CLOSE) {
            Some(end) if self.state == Thinking::Inside => {
                self.state = Thinking::Over;
                self.held.split_off(end + CLOSE.len())
            }
            _ => String::new(),
        }
    }

    /// The reply ended before it became clear whether it was a thought.
    fn rest(&mut self) -> String {
        if self.state == Thinking::Unknown { std::mem::take(&mut self.held) } else { String::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{Seen, endpoint, events, serve};
    use super::super::{NoTools, Protocol, ToolSpec};
    use super::*;

    async fn ask(status: u16, answer: String) -> (Result<Reply>, String, Seen, Endpoint) {
        let (base, server) = serve(vec![(status, answer)]).await;
        let to = endpoint(Protocol::Chat, &base);
        let tools = [ToolSpec { name: "press", description: "d", parameters: json!({"type":"object"}) }];
        let request = Request { instructions: "i", history: &[Message::User("жми".into())], tools: &tools };
        let mut shown = String::new();
        let reply = Client::new().unwrap().respond(&to, &request, &mut |t| shown.push_str(t)).await;
        (reply, shown, server.await.unwrap(), to)
    }

    fn delta(delta: Value) -> Value {
        json!({ "choices": [{ "delta": delta }] })
    }

    fn end(reason: &str) -> Value {
        json!({ "choices": [{ "delta": {}, "finish_reason": reason }] })
    }

    #[tokio::test]
    async fn streams_text() {
        let stream = events(&[
            delta(json!({"role":"assistant","content":""})),
            delta(json!({"content":"\n\nПри"})),
            delta(json!({"content":"вет"})),
            end("stop"),
            json!({"choices":[],"usage":{}}),
        ]) + "data: [DONE]\n\n";
        let (reply, shown, seen, _) = ask(200, stream).await;
        assert_eq!((reply.unwrap().text.as_str(), shown.as_str()), ("Привет", "Привет"));
        let (head, sent) = &seen[0];
        assert!(head.starts_with("post /chat/completions") && head.contains("bearer test-key"));
        assert_eq!(sent["messages"][0], json!({"role":"system","content":"i"}));
        assert_eq!(sent["tools"][0]["function"]["name"], "press");
        assert_eq!(sent["stream"], true);
    }

    #[tokio::test]
    async fn collects_calls_and_returns_reasoning() {
        let stream = events(&[
            delta(json!({"reasoning_content":"ду"})),
            delta(json!({"reasoning_content":"маю"})),
            delta(json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"press","arguments":""}}]})),
            delta(json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"element\""}}]})),
            delta(json!({"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]})),
            delta(json!({"tool_calls":[{"index":1,"id":"b","function":{"name":"list","arguments":""}}]})),
            end("tool_calls"),
        ]);
        let (reply, _, _, mut to) = ask(200, stream).await;
        let reply = reply.unwrap();
        assert_eq!(reply.calls[0].arguments, "{\"element\":1}");
        assert_eq!((reply.calls[1].name.as_str(), reply.calls[1].arguments.as_str()), ("list", "{}"));

        let history =
            [Message::Assistant(reply), Message::Tool { call: "a".into(), output: "ok".into(), picture: None }];
        let request = Request { instructions: "", history: &history, tools: &[] };
        let sent = body(&to, &request);
        assert_eq!(sent["messages"][1]["reasoning_content"], "думаю");
        assert_eq!(sent["messages"][1]["tool_calls"][0]["id"], "a");
        assert!(sent["messages"][1]["tool_calls"][0].get("index").is_none());
        assert_eq!(sent["messages"][2]["tool_call_id"], "a");
        assert!(sent.get("tools").is_none());
        to.model = "other".into();
        assert!(body(&to, &request)["messages"][1].get("reasoning_content").is_none());
    }

    #[tokio::test]
    async fn separates_calls_with_the_same_number() {
        for index in [json!(0), Value::Null] {
            let call = |id: &str| json!({"index":index,"id":id,"function":{"name":"press","arguments":"{}"}});
            let stream = events(&[delta(json!({"tool_calls":[call("a"), call("b")]})), end("stop")]);
            let calls = ask(200, stream).await.0.unwrap().calls;
            assert_eq!(calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        }
    }

    #[tokio::test]
    async fn accepts_an_answer_in_one_piece() {
        let body = json!({"choices":[{"message":{"content":"Привет"},"finish_reason":"stop"}]}).to_string();
        let (reply, shown, ..) = ask(200, body).await;
        assert_eq!((reply.unwrap().text.as_str(), shown.as_str()), ("Привет", "Привет"));
    }

    #[tokio::test]
    async fn reports_failures() {
        let cut = events(&[delta(json!({"content":"При"}))]);
        assert!(ask(200, cut).await.0.unwrap_err().to_string().contains("оборвался"));
        let failed = events(&[json!({"error":{"message":"Provider died","code":502}})]);
        assert!(ask(200, failed).await.0.unwrap_err().to_string().contains("Provider died"));
        let refused = json!({"error":{"message":"registry/gemma does not support tools"}}).to_string();
        assert!(ask(400, refused).await.0.unwrap_err().is::<NoTools>());
        assert!(ask(200, events(&[end("length")])).await.0.is_err());
    }

    #[test]
    fn hides_thoughts_in_any_pieces() {
        for (whole, seen) in [
            ("<think>так, <b> да</think>\nПривет", "\nПривет"),
            ("Привет <think>", "Привет <think>"),
            ("<th", "<th"),
            ("<think>не закончил", ""),
        ] {
            let letters: Vec<char> = whole.chars().collect();
            for size in 1..=letters.len() {
                let mut thoughts = Thoughts::default();
                let mut text: String =
                    letters.chunks(size).map(|part| thoughts.hide(&part.iter().collect::<String>())).collect();
                text += &thoughts.rest();
                assert_eq!(text, seen, "{size}");
            }
        }
    }

    #[test]
    fn reads_different_lists() {
        assert_eq!(models(&json!([{"id":"a"}])).unwrap().len(), 1);
        assert_eq!(models(&json!({"models":[{"name":"a"}]})).unwrap()[0].id, "a");
        assert!(models(&json!({})).is_err());
    }
}
