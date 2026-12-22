//! The Responses API. The ChatGPT sign-in works only with it.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::sse::Decoder;
use super::{Call, Client, Endpoint, Message, Model, Reply, Request, broken};

pub fn models(body: &Value) -> Result<Vec<Model>> {
    let list = body["models"].as_array().context("Непонятный список моделей")?;
    let visible = list.iter().filter(|model| model["visibility"] == "list");
    Ok(visible
        .filter_map(|model| {
            let id = model["slug"].as_str()?.to_owned();
            let name = model["display_name"].as_str().unwrap_or(&id).to_owned();
            Some(Model { id, name })
        })
        .collect())
}

fn body(to: &Endpoint, request: &Request) -> Value {
    let mut input = Vec::new();
    for message in request.history {
        match message {
            Message::User(text) => input.push(json!({ "role": "user", "content": text })),
            Message::Assistant(reply) if reply.origin == to.origin() => input.extend(reply.native.iter().cloned()),
            Message::Assistant(reply) => {
                if !reply.text.is_empty() {
                    input.push(json!({ "role": "assistant", "content": reply.text }));
                }
                input.extend(reply.calls.iter().map(|call| {
                    json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments
                    })
                }));
            }
            Message::Tool { call, output, picture } => {
                let output = match picture {
                    Some(picture) => json!([
                        { "type": "input_text", "text": output },
                        { "type": "input_image", "image_url": picture }
                    ]),
                    None => json!(output),
                };
                input.push(json!({ "type": "function_call_output", "call_id": call, "output": output }));
            }
        }
    }
    let tools: Vec<_> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "strict": true,
                "parameters": tool.parameters
            })
        })
        .collect();
    json!({
        "model": to.model,
        "instructions": request.instructions,
        "input": input,
        "tools": tools,
        // The assistant works by small steps, and long thinking before each of them is slow.
        "reasoning": { "effort": "low" },
        // Nothing is stored on the server, so reasoning travels with the history.
        "include": ["reasoning.encrypted_content"],
        "store": false,
        "stream": true,
    })
}

pub async fn respond(
    client: &Client,
    to: &Endpoint,
    request: &Request<'_>,
    on_text: &mut impl FnMut(&str),
) -> Result<Reply> {
    let mut response = client.post(to, "responses", &body(to, request)).await?;
    let mut decoder = Decoder::default();
    let mut text = String::new();
    let mut native = Vec::new();
    while let Some(chunk) = response.chunk().await.context("Связь с моделью прервалась")? {
        for data in decoder.push(&chunk) {
            let Ok(mut event) = serde_json::from_str::<Value>(&data) else { continue };
            match event["type"].as_str().unwrap_or_default() {
                "response.output_text.delta" => {
                    let delta = event["delta"].as_str().unwrap_or_default();
                    text.push_str(delta);
                    on_text(delta);
                }
                "response.output_item.done" => native.push(event["item"].take()),
                "response.completed" => {
                    let calls = native.iter().filter(|item| item["type"] == "function_call").map(|item| {
                        let field = |name: &str| item[name].as_str().unwrap_or_default().to_owned();
                        Call { id: field("call_id"), name: field("name"), arguments: field("arguments") }
                    });
                    return Ok(Reply { text, calls: calls.collect(), native, origin: to.origin() });
                }
                "response.failed" => return Err(broken(to, &event["response"])),
                "response.incomplete" => bail!("Модель остановилась, не закончив ответ"),
                "error" => return Err(broken(to, &event)),
                _ => {}
            }
        }
    }
    bail!("Ответ модели оборвался")
}

#[cfg(test)]
mod tests {
    use super::super::testing::{endpoint, events, serve};
    use super::super::{Protocol, ToolSpec};
    use super::*;

    #[tokio::test]
    async fn streams_text_and_replays_reasoning_to_the_same_model_only() {
        let call = json!({"type":"function_call","call_id":"c1","name":"press","arguments":"{}"});
        let stream = events(&[
            json!({"type":"response.output_text.delta","delta":"Гото"}),
            json!({"type":"response.output_text.delta","delta":"во"}),
            json!({"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"e"}}),
            json!({"type":"response.output_item.done","item":call}),
            json!({"type":"response.completed"}),
        ]);
        let (base, server) = serve(vec![(200, stream)]).await;
        let mut to = endpoint(Protocol::Responses, &base);
        let tools = [ToolSpec { name: "press", description: "", parameters: json!({"type":"object"}) }];
        let request = Request { instructions: "i", history: &[Message::User("жми".into())], tools: &tools };
        let mut shown = String::new();
        let reply = Client::new().unwrap().respond(&to, &request, &mut |t| shown.push_str(t)).await.unwrap();
        assert_eq!((shown.as_str(), reply.text.as_str()), ("Готово", "Готово"));
        assert_eq!(reply.calls, [Call { id: "c1".into(), name: "press".into(), arguments: "{}".into() }]);
        let (head, sent) = &server.await.unwrap()[0];
        assert!(head.contains("authorization: bearer test-key"));
        assert_eq!(sent["store"], false);
        assert_eq!(sent["reasoning"]["effort"], "low");
        assert_eq!(sent["tools"][0]["strict"], true);

        let history = [Message::Assistant(reply)];
        let again = Request { history: &history, ..request };
        assert_eq!(body(&to, &again)["input"][0]["encrypted_content"], "e");
        to.model = "other".into();
        let input = body(&to, &again)["input"].clone();
        assert_eq!(input[0], json!({"role":"assistant","content":"Готово"}));
        assert_eq!(input[1]["call_id"], "c1");
    }

    #[tokio::test]
    async fn explains_the_limit() {
        let body = json!({"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"x"}}).to_string();
        let (base, _server) = serve(vec![(429, body)]).await;
        let request = Request { instructions: "", history: &[], tools: &[] };
        let to = endpoint(Protocol::Responses, &base);
        let error = Client::new().unwrap().respond(&to, &request, &mut |_| {}).await.unwrap_err();
        assert!(error.to_string().contains("Лимит ChatGPT"));
    }

    #[tokio::test]
    async fn a_cut_stream_is_an_error() {
        let (base, _server) =
            serve(vec![(200, events(&[json!({"type":"response.output_text.delta","delta":"При"})]))]).await;
        let request = Request { instructions: "", history: &[], tools: &[] };
        let to = endpoint(Protocol::Responses, &base);
        assert!(Client::new().unwrap().respond(&to, &request, &mut |_| {}).await.is_err());
    }

    #[test]
    fn lists_only_visible_models() {
        let body = json!({"models":[
            {"slug":"hidden","display_name":"H","visibility":"hide"},
            {"slug":"gpt-6-luna","display_name":"Luna","visibility":"list"}
        ]});
        assert_eq!(models(&body).unwrap(), [Model { id: "gpt-6-luna".into(), name: "Luna".into() }]);
    }
}
