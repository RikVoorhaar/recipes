use serde_json::{json, Value};

/// Call an authenticated MCP tool and decode its JSON text result.
pub async fn tool(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let result = call(client, base, token, name, arguments).await;
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().expect("tool text"))
        .expect("tool JSON")
}

/// Return the tool result, including errors and non-text content. Most tests do
/// not care about categories, so a publish that lacks them is repeated with a
/// placeholder; use `call_exact` to test the requirement itself.
pub async fn call(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    name: &str,
    mut arguments: Value,
) -> Value {
    let result = call_exact(client, base, token, name, arguments.clone()).await;
    let missing = result["content"][0]["text"]
        .as_str()
        .filter(|_| name == "publish_draft" && result["isError"] == true)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|error| error["details"]["missing_categories"].as_array().cloned());
    let Some(missing) = missing else {
        return result;
    };
    arguments["ingredients"] = missing
        .iter()
        .map(|name| json!({"name":name,"categories":["baking"]}))
        .collect();
    call_exact(client, base, token, name, arguments).await
}

/// Return the tool result for exactly these arguments.
pub async fn call_exact(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let response = client
        .post(format!("{base}/mcp"))
        .bearer_auth(token)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
        .send()
        .await
        .expect("MCP request");
    assert_eq!(response.status(), 200);
    let response: Value = response.json().await.expect("MCP JSON response");
    assert!(response["result"].is_object(), "{response}");
    response["result"].clone()
}
