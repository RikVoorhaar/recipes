use axum::{routing::post, Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageBuffer, ImageFormat, Rgb};
use recipe_app::{
    app_with_mcp_origins, configure_tokens, cover::Generator, database, storage::FileImageStorage,
};
use serde_json::{json, Value};
use std::{io::Cursor, sync::Arc};
use tokio::net::TcpListener;

async fn server() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut png = Cursor::new(Vec::new());
    ImageBuffer::from_pixel(2, 2, Rgb::<u8>([180, 80, 20]))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let encoded = STANDARD.encode(png.into_inner());
    let provider = Router::new().route(
        "/",
        post(move || {
            let encoded = encoded.clone();
            async move { Json(json!({"data":[{"b64_json":encoded}]})) }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let generator =
        Generator::with_test_endpoint("test-key".into(), None, None, &provider_url).unwrap();
    let pool = database::connect(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    database::migrate(&pool).await.unwrap();
    configure_tokens(&pool, &["owner:first".into(), "other:second".into()])
        .await
        .unwrap();
    let app = app_with_mcp_origins(
        pool,
        Arc::new(FileImageStorage::new(dir.path().join("images"))),
        Some(Arc::new(generator)),
        vec!["http://localhost:6274".into()],
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (dir, url)
}

#[tokio::test]
async fn modern_tool_call_arguments_must_be_objects_when_present() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    for name in ["get_guidelines", "save_draft"] {
        for arguments in [
            json!([]),
            json!("invalid"),
            json!(null),
            json!(42),
            json!(true),
        ] {
            let body = json!({"jsonrpc":"2.0","id":"call","method":"tools/call","params":{
                "name":name, "arguments":arguments,
                "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
            }});
            let response = client
                .post(&url)
                .bearer_auth("first")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", name)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["id"], "call");
            assert_eq!(body["error"]["code"], -32602);
            assert!(body.get("result").is_none());
        }
    }
    assert_eq!(
        tool_json(
            &tool(
                &client,
                &url,
                "authorization",
                "Bearer first",
                "list_drafts",
                json!({})
            )
            .await
        ),
        json!([])
    );
    for arguments in [None, Some(json!({}))] {
        let mut params = json!({"name":"get_guidelines","_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}
        }});
        if let Some(arguments) = arguments {
            params["arguments"] = arguments;
        }
        let response: Value = client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "get_guidelines")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(response["result"]["resultType"], "complete");
        assert_ne!(response["result"]["isError"], true);
    }
    let legacy = tool(
        &client,
        &url,
        "authorization",
        "Bearer first",
        "get_guidelines",
        json!([]),
    )
    .await;
    assert_ne!(legacy["isError"], true);
    assert!(legacy["content"].is_array());
}

#[tokio::test]
async fn cache_hints_are_modern_only_and_only_on_cacheable_successes() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    for (method, name) in [
        ("server/discover", None),
        ("tools/list", None),
        ("resources/list", None),
        ("resources/read", Some("recipe://guidelines")),
        ("tools/call", Some("get_guidelines")),
        ("resources/read", Some("recipe://missing")),
    ] {
        let mut params = json!({"_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}
        }});
        if let Some(name) = name {
            params[if method == "resources/read" {
                "uri"
            } else {
                "name"
            }] = json!(name);
        }
        let mut request = client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method);
        if let Some(name) = name {
            request = request.header("mcp-name", name);
        }
        let response: Value = request
            .json(&json!({
                "jsonrpc":"2.0","id":1,"method":method,"params":params
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if method == "resources/read" && name == Some("recipe://missing") {
            assert_eq!(response["error"]["code"], -32602);
            assert!(response.get("result").is_none());
        } else if method == "tools/call" {
            assert!(response["result"].get("ttlMs").is_none());
            assert!(response["result"].get("cacheScope").is_none());
        } else {
            assert_eq!(response["result"]["ttlMs"], 0);
            assert_eq!(response["result"]["cacheScope"], "private");
            assert!(response["result"]["_meta"].get("ttlMs").is_none());
        }
    }
    for (method, params) in [
        ("tools/list", json!({})),
        ("resources/list", json!({})),
        ("resources/read", json!({"uri":"recipe://guidelines"})),
    ] {
        let response = rpc(
            &client,
            &url,
            "authorization",
            "Bearer first",
            method,
            params,
        )
        .await;
        assert!(response["result"].get("ttlMs").is_none());
        assert!(response["result"].get("cacheScope").is_none());
    }
}

#[tokio::test]
async fn modern_batch_cannot_dispatch_through_legacy_version() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"save_draft","arguments":{"document":{"title":"Must not exist"}},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }}
    ]);
    for mirrored_method in [false, true] {
        let mut request = client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", "2025-03-26")
            .json(&batch);
        if mirrored_method {
            request = request.header("mcp-method", "tools/list");
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            -32600
        );
    }
    assert_eq!(
        tool_json(
            &tool(
                &client,
                &url,
                "authorization",
                "Bearer first",
                "list_drafts",
                json!({})
            )
            .await
        ),
        json!([])
    );
}

#[tokio::test]
async fn malformed_modern_version_headers_return_header_mismatch() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let body = json!({"jsonrpc":"2.0","id":"version-check","method":"tools/list","params":{"_meta":{
        "io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}
    }}});
    let requests = [
        client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-method", "tools/list")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-protocol-version", "2026-07-28"),
        client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-method", "tools/list")
            .header("mcp-protocol-version", "2026-07-28, 2026-07-28"),
        client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-method", "tools/list")
            .header(
                "mcp-protocol-version",
                reqwest::header::HeaderValue::from_bytes(b"\x80").unwrap(),
            ),
    ];
    for request in requests {
        let response = request.json(&body).send().await.unwrap();
        assert_eq!(response.status(), 400);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["id"], "version-check");
        assert_eq!(error["error"]["code"], -32020);
    }
}

#[tokio::test]
async fn unknown_tool_is_protocol_error_only_for_modern_clients() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let body = json!({"jsonrpc":"2.0","id":42,"method":"tools/call","params":{
        "name":"not_a_tool","arguments":{},
        "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
    }});
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "not_a_tool")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["id"], 42);
    assert_eq!(error["error"]["code"], -32602);
    let legacy = tool(
        &client,
        &url,
        "authorization",
        "Bearer first",
        "not_a_tool",
        json!({}),
    )
    .await;
    assert_eq!(legacy["isError"], true);
    let known_failure = client.post(&url).bearer_auth("first")
        .header("mcp-protocol-version","2026-07-28")
        .header("mcp-method","tools/call").header("mcp-name","get_draft")
        .json(&json!({"jsonrpc":"2.0","id":43,"method":"tools/call","params":{
            "name":"get_draft","arguments":{"id":"missing"},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }})).send().await.unwrap();
    assert_eq!(
        known_failure.json::<Value>().await.unwrap()["result"]["isError"],
        true
    );
}

async fn rpc(
    client: &reqwest::Client,
    url: &str,
    header: &str,
    value: &str,
    method: &str,
    params: Value,
) -> Value {
    let response = client
        .post(url)
        .header(header, value)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    response.json().await.unwrap()
}

async fn tool(
    client: &reqwest::Client,
    url: &str,
    header: &str,
    value: &str,
    name: &str,
    args: Value,
) -> Value {
    rpc(
        client,
        url,
        header,
        value,
        "tools/call",
        json!({"name":name,"arguments":args}),
    )
    .await["result"]
        .clone()
}

fn tool_json(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn activity_under_write_lock_does_not_starve_requests_or_token_management() {
    let (dir, url) = server().await;
    let pool = database::connect(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("UPDATE api_tokens SET label=label WHERE label='owner'")
        .execute(&mut *writer)
        .await
        .unwrap();
    let client = reqwest::Client::new();
    let requests = (0..100).map(|_| {
        client
            .post(&url)
            .bearer_auth("first")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
    });
    let responses = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        futures_util::future::join_all(requests),
    )
    .await
    .expect("reads must not wait for activity writes");
    assert!(responses.into_iter().all(|r| r.unwrap().status() == 200));
    writer.commit().await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        recipe_app::token::revoke(&pool, "owner"),
    )
    .await
    .expect("revoke should not be starved")
    .unwrap();
    let response = client
        .post(&url)
        .bearer_auth("first")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn host_cli_changes_are_visible_to_running_mcp_and_rotation_keeps_drafts() {
    let (dir, url) = server().await;
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_recipe-app"))
            .env("APP__DATABASE_PATH", dir.path().join("db.sqlite"))
            .env("APP__CONTENT_DIR", dir.path().join("images"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let first = run(&["token", "create", "--label", "cli-owner"]);
    let client = reqwest::Client::new();
    let saved = tool_json(
        &tool(
            &client,
            &url,
            "authorization",
            &format!("Bearer {first}"),
            "save_draft",
            json!({"document":{"title":"Private"}}),
        )
        .await,
    );
    let second = run(&["token", "rotate", "--label", "cli-owner"]);
    let request = |secret: &str| {
        client
            .post(&url)
            .bearer_auth(secret)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
    };
    let modern_request = |secret: &str| {
        client.post(&url).bearer_auth(secret)
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "get_draft")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"get_draft","arguments":{"id":saved["id"]},
                "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
            }}))
    };
    assert_eq!(request(&first).send().await.unwrap().status(), 401);
    assert_eq!(modern_request(&first).send().await.unwrap().status(), 401);
    let modern_draft: Value = modern_request(&second)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tool_json(&modern_draft["result"])["id"], saved["id"]);
    let draft = tool_json(
        &tool(
            &client,
            &url,
            "authorization",
            &format!("Bearer {second}"),
            "get_draft",
            json!({"id":saved["id"]}),
        )
        .await,
    );
    assert_eq!(draft["id"], saved["id"]);
    run(&["token", "revoke", "--label", "cli-owner"]);
    assert_eq!(request(&second).send().await.unwrap().status(), 401);
    assert_eq!(modern_request(&second).send().await.unwrap().status(), 401);
    let pool = database::connect(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe_drafts WHERE id=?")
        .bind(saved["id"].as_str().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn batching_depends_on_protocol_version_and_preserves_identity() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"ping"},
        {"jsonrpc":"2.0","method":"notifications/initialized"},
        {"jsonrpc":"2.0","id":"save","method":"tools/call","params":{"name":"save_draft","arguments":{"document":{"title":"Private"}}}},
        {"jsonrpc":"2.0","id":3,"method":"unknown"},
        42
    ]);
    // Older clients omit the version header; explicit 2025-03-26 also batches.
    for version in [None, Some("2025-03-26"), Some("2024-11-05")] {
        let mut request = client.post(&url).bearer_auth("first").json(&batch);
        if let Some(version) = version {
            request = request.header("mcp-protocol-version", version);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200);
        let values: Value = response.json().await.unwrap();
        let responses = values.as_array().unwrap();
        assert_eq!(responses.len(), 4);
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[1]["id"], "save");
        let saved = tool_json(&responses[1]["result"]);
        assert_eq!(responses[2]["error"]["code"], -32601);
        assert_eq!(responses[3]["error"]["code"], -32600);
        assert!(responses[3]["id"].is_null());
        let other = tool(
            &client,
            &url,
            "x-api-key",
            "second",
            "get_draft",
            json!({"id":saved["id"]}),
        )
        .await;
        assert_eq!(other["isError"], true);
    }
    let notifications = json!([
        {"jsonrpc":"2.0","method":"notifications/initialized"},
        {"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}
    ]);
    let response = client
        .post(&url)
        .bearer_auth("first")
        .json(&notifications)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 202);
    assert!(response.bytes().await.unwrap().is_empty());
    for version in ["2025-06-18", "2025-11-25"] {
        let response = client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", version)
            .json(&batch)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("first")
            .json(&json!([]))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("wrong")
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("first")
            .header("origin", "https://evil.example")
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
}

#[tokio::test]
async fn legacy_initialize_does_not_negotiate_modern_protocol() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let initialized = rpc(
        &client,
        &url,
        "authorization",
        "Bearer first",
        "initialize",
        json!({"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    )
    .await;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
}

#[tokio::test]
async fn tool_annotations_match_across_protocol_eras() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let legacy = rpc(
        &client,
        &url,
        "authorization",
        "Bearer first",
        "tools/list",
        json!({}),
    )
    .await;
    let modern: Value = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/list")
        .json(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            }}}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let catalog = legacy["result"]["tools"].as_array().unwrap();
    assert_eq!(catalog.len(), 26);
    assert_eq!(legacy["result"]["tools"], modern["result"]["tools"]);
    for tool in catalog {
        assert!(tool["title"]
            .as_str()
            .is_some_and(|title| !title.is_empty()));
        for hint in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(
                tool["annotations"][hint].is_boolean(),
                "{}: {hint}",
                tool["name"]
            );
        }
    }
}

#[tokio::test]
async fn modern_discovery_calls_validation_and_isolation() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
    let request = |method: &str, params: Value| {
        let mut params = params;
        params["_meta"] = meta.clone();
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    };
    for method in ["server/discover", "tools/list"] {
        let response = client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method)
            .json(&request(method, json!({})))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["result"]["resultType"], "complete");
        if method == "server/discover" {
            assert_eq!(body["result"]["supportedVersions"][0], "2026-07-28");
        } else {
            assert!(!body["result"]["tools"].as_array().unwrap().is_empty());
        }
    }
    let body = request(
        "tools/call",
        json!({"name":"save_draft","arguments":{"document":{"title":"Private"}}}),
    );
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "save_draft")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let saved: Value = response.json().await.unwrap();
    let draft = tool_json(&saved["result"]);
    let body = request(
        "tools/call",
        json!({"name":"get_draft","arguments":{"id":draft["id"]}}),
    );
    let response = client
        .post(&url)
        .bearer_auth("second")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "get_draft")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.json::<Value>().await.unwrap()["result"]["isError"],
        true
    );
    for name in [None, Some("wrong"), Some("=?base64?Z2V0X2RyYWZ0?=")] {
        let mut req = client
            .post(&url)
            .bearer_auth("second")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .json(&body);
        if let Some(name) = name {
            req = req.header("mcp-name", name);
        }
        let response = req.send().await.unwrap();
        if name == Some("=?base64?Z2V0X2RyYWZ0?=") {
            assert_eq!(response.status(), 200);
        } else {
            assert_eq!(response.status(), 400);
            assert_eq!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                -32020
            );
        }
    }
    let unknown = request("unknown/method", json!({}));
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "unknown/method")
        .json(&unknown)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        -32601
    );
    let body = request("tools/list", json!({}));
    for (version, method, expected) in [
        (None, Some("tools/list"), -32020),
        (Some("2026-07-28"), None, -32020),
        (Some("2026-07-28"), Some("ping"), -32020),
        (Some("2027-01-01"), Some("tools/list"), -32020),
    ] {
        let mut req = client.post(&url).bearer_auth("first").json(&body);
        if let Some(v) = version {
            req = req.header("mcp-protocol-version", v);
        }
        if let Some(v) = method {
            req = req.header("mcp-method", v);
        }
        let response = req.send().await.unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            expected
        );
    }
    let mut missing = body.clone();
    missing["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/list")
        .json(&missing)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        -32602
    );
    let mut future = body.clone();
    future["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2027-01-01");
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("mcp-protocol-version", "2027-01-01")
        .header("mcp-method", "tools/list")
        .json(&future)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        -32022
    );
}

#[tokio::test]
async fn complete_workflow_for_both_headers_and_private_drafts() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    for (header, value) in [("authorization", "Bearer first"), ("x-api-key", "second")] {
        let init = rpc(&client, &url, header, value, "initialize", json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}})).await;
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        let notification = client
            .post(&url)
            .header(header, value)
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .send()
            .await
            .unwrap();
        assert_eq!(notification.status(), 202);
        let list = rpc(&client, &url, header, value, "tools/list", json!({})).await;
        assert!(!list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "upload_image"));
        assert_ne!(
            tool(&client, &url, header, value, "get_guidelines", json!({})).await["isError"],
            true
        );
        let title = format!("Tomato soup {value}");
        let document =
            json!({"title":title,"tags":["Main dish"],"servings":2,"body":"Cook @tomato{2}."});
        let draft = tool_json(
            &tool(
                &client,
                &url,
                header,
                value,
                "save_draft",
                json!({"document":document}),
            )
            .await,
        );
        let (other_header, other_value) = if value == "second" {
            ("authorization", "Bearer first")
        } else {
            ("x-api-key", "second")
        };
        let other = tool(
            &client,
            &url,
            other_header,
            other_value,
            "get_draft",
            json!({"id":draft["id"]}),
        )
        .await;
        assert_eq!(other["isError"], true);
        assert_ne!(
            tool(
                &client,
                &url,
                header,
                value,
                "validate_recipe",
                json!({"title":title,"tags":["Main dish"],"servings":2,"body":"Cook @tomato{2}.","draft_id":draft["id"]})
            )
            .await["isError"],
            true
        );
        let cover = tool(&client, &url, header, value, "generate_cover", json!({"draft_id":draft["id"],"expected_revision":draft["revision"],"dish_description":"Tomato soup"})).await;
        let cover_data = tool_json(&cover);
        let published = tool_json(&tool(&client, &url, header, value, "publish_draft", json!({"id":draft["id"],"expected_revision":draft["revision"],"image_ref":cover_data["image_ref"],"ingredients":[{"name":"tomato","categories":["vegetables"]}]})).await);
        assert!(published["recipe"]["image"].is_object(), "{published}");
    }
}

#[tokio::test]
async fn transport_security_and_protocol_errors() {
    let (_dir, url) = server().await;
    let client = reqwest::Client::new();
    let malformed = client
        .post(&url)
        .bearer_auth("first")
        .header("content-type", "application/json")
        .body(r#"{"name":"incomplete""#)
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), 400);
    let error: Value = malformed.json().await.unwrap();
    assert_eq!(error["error"]["code"], -32700);
    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    assert_eq!(client.get(&url).send().await.unwrap().status(), 405);
    for req in [
        client.post(&url),
        client.post(&url).bearer_auth("wrong"),
        client.post(&url).header("authorization", "Basic first"),
        client
            .post(&url)
            .bearer_auth("first")
            .header("x-api-key", "first"),
        client
            .post(&url)
            .header("authorization", "Bearer first")
            .header("authorization", "Bearer first"),
        client.post(&url).header("x-api-key", "first,second"),
    ] {
        let response = req.json(&body).send().await.unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
    }
    for origin in [
        "null",
        "http://localhost:6274.evil",
        "http://localhost:6274/path",
        "https://evil.example",
    ] {
        assert_eq!(
            client
                .post(&url)
                .bearer_auth("first")
                .header("origin", origin)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let spoofed = client
        .post(&url)
        .bearer_auth("first")
        .header("host", "evil.example")
        .header("origin", "http://evil.example")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoofed.status(), 403);
    assert_eq!(
        client
            .get(&url)
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let response = client
        .post(&url)
        .bearer_auth("first")
        .header("origin", "http://localhost:6274")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "http://localhost:6274"
    );
    let response = client
        .request(reqwest::Method::OPTIONS, &url)
        .header("origin", "http://localhost:6274")
        .header("access-control-request-method", "POST")
        .header(
            "access-control-request-headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "http://localhost:6274"
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("first")
            .header("mcp-protocol-version", "unsupported")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("first")
            .header("content-type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
}
