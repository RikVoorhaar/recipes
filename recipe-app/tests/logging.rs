//! What requests, tool calls and cover generation leave in the logs, and how
//! the logs are read back through MCP.
use axum::{http::StatusCode, routing::post, Json, Router};
use recipe_app::{
    app_with_public_base_url, configure_tokens,
    cover::Generator,
    database,
    logs::{self, LogFile},
    storage::FileImageStorage,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::net::TcpListener;

#[allow(dead_code)]
#[path = "support/mcp.rs"]
mod mcp;

const SECRET: &str = "a-very-secret-token";
const PROVIDER_KEY: &str = "provider-key-1234";

struct Logged {
    directory: TempDir,
    url: String,
    client: reqwest::Client,
    // Log lines from this test's thread go to its own file.
    _subscriber: tracing::subscriber::DefaultGuard,
}

impl Logged {
    async fn start(provider: &str) -> Self {
        let directory = TempDir::new().unwrap();
        let file = Arc::new(LogFile::open(&directory.path().join("logs"), 1_000_000, 2).unwrap());
        let subscriber = tracing::subscriber::set_default(logs::subscriber(
            Some(file.clone()),
            vec![PROVIDER_KEY.into()],
        ));
        let pool = database::connect(&directory.path().join("db.sqlite"))
            .await
            .unwrap();
        database::migrate(&pool).await.unwrap();
        configure_tokens(&pool, &[format!("kitchen:{SECRET}")])
            .await
            .unwrap();
        let generator =
            Generator::with_test_endpoint(PROVIDER_KEY.into(), None, None, provider).unwrap();
        let app = app_with_public_base_url(
            pool,
            Arc::new(FileImageStorage::new(directory.path().join("content"))),
            Some(Arc::new(generator)),
            vec![],
            None,
            Some(file),
        );
        Self {
            url: serve(app).await,
            directory,
            client: reqwest::Client::new(),
            _subscriber: subscriber,
        }
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.directory.path().join("logs/recipes.log")).unwrap()
    }

    /// Logged entries whose message contains `message`.
    fn entries(&self, message: &str) -> Vec<Value> {
        self.text()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|entry| entry["message"].as_str().unwrap().contains(message))
            .collect()
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        mcp::call_exact(&self.client, &self.url, SECRET, tool, arguments).await
    }

    async fn draft(&self) -> Value {
        let saved = self
            .call("save_draft", json!({"document":{"title":"Soup"}}))
            .await;
        content(&saved)
    }
}

fn content(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

/// Nothing listens here, so connecting fails.
const UNREACHABLE: &str = "http://127.0.0.1:1/images";

#[tokio::test]
async fn requests_are_logged_with_their_id_and_token_label_but_no_secret() {
    let app = Logged::start(UNREACHABLE).await;
    let response = app
        .client
        .post(format!("{}/mcp?key=in-the-query", app.url))
        .bearer_auth(SECRET)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_tags"}}))
        .send()
        .await
        .unwrap();
    let id = response.headers()["x-request-id"].to_str().unwrap();
    let request = &app.entries("request completed")[0];
    assert_eq!(request["level"], "INFO");
    assert_eq!(request["span"]["request_id"], id);
    assert_eq!(request["span"]["token"], "kitchen");
    assert_eq!(request["method"], "POST");
    assert_eq!(request["path"], "/mcp");
    assert_eq!(request["status"], 200);
    assert!(request["duration_ms"].is_u64());
    let tool = &app.entries("tool call completed")[0];
    assert_eq!(tool["tool"], "list_tags");
    assert_eq!(tool["token"], "kitchen");
    assert_eq!(tool["span"]["request_id"], id);

    // Rejected and unknown requests are not server errors.
    let rejected = app.client.post(format!("{}/mcp", app.url));
    let rejected = rejected.bearer_auth("wrong-secret").send().await.unwrap();
    assert_eq!(rejected.status(), 401);
    assert_eq!(app.entries("authentication failed")[0]["level"], "WARN");
    let missing = app.client.get(format!("{}/recipes/nope", app.url));
    assert_eq!(missing.send().await.unwrap().status(), 404);
    assert_eq!(app.entries("request completed")[2]["level"], "INFO");
    // Health checks would drown out everything else.
    let health = app.client.get(format!("{}/health", app.url));
    assert!(health
        .send()
        .await
        .unwrap()
        .headers()
        .contains_key("x-request-id"));

    let text = app.text();
    for hidden in [
        SECRET,
        "wrong-secret",
        "uthorization",
        "in-the-query",
        "/health",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
}

#[tokio::test]
async fn a_failed_tool_call_logs_one_warning_with_its_cause() {
    let app = Logged::start(UNREACHABLE).await;
    let draft = app.draft().await;
    let failed = app
        .call(
            "publish_draft",
            json!({"id":draft["id"],"expected_revision":1}),
        )
        .await;
    assert_eq!(failed["isError"], true);
    let warnings: Vec<_> = app
        .entries("")
        .into_iter()
        .filter(|entry| entry["level"] != "INFO")
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["level"], "WARN");
    assert_eq!(warnings[0]["message"], "tool call failed");
    assert_eq!(warnings[0]["tool"], "publish_draft");
    assert_eq!(warnings[0]["id"], draft["id"]);
    assert!(warnings[0]["error"]
        .as_str()
        .unwrap()
        .contains("Draft is incomplete"));
    assert!(warnings[0]["span"]["request_id"].is_string());
    // The recipe itself is not logged.
    assert!(!app.text().contains("Soup"));
}

#[tokio::test]
async fn a_failed_cover_can_be_explained_from_its_request_id() {
    let provider = serve(Router::new().route(
        "/images",
        post(|| async {
            let error = json!({"error":{"code":402,"message":"Insufficient credits for provider-key-1234","metadata":{"raw":"upstream detail"}}});
            (StatusCode::PAYMENT_REQUIRED, Json(error))
        }),
    ))
    .await;
    let app = Logged::start(&format!("{provider}/images")).await;
    let draft = app.draft().await;
    let failed = app
        .call(
            "generate_cover",
            json!({"draft_id":draft["id"],"expected_revision":1,"dish_description":"Tomato soup"}),
        )
        .await;
    // The client gets a generic message and the ID to look it up with.
    let error = content(&failed);
    assert_eq!(error["code"], "cover_generation_failed");
    assert_eq!(error["message"], "cover provider request failed");
    let id = error["request_id"].as_str().unwrap();

    let found = app
        .call("get_logs", json!({"request_id":id,"level":"error"}))
        .await;
    let found = content(&found);
    assert_eq!(found["has_more"], false);
    let entries = found["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["kind"], "http_status");
    assert_eq!(entries[0]["status"], 402);
    assert_eq!(entries[0]["target_id"], draft["id"]);
    assert!(entries[0]["model"].is_string() && entries[0]["duration_ms"].is_u64());
    let message = entries[0]["provider_message"].as_str().unwrap();
    assert!(message.contains("Insufficient credits"));
    assert!(message.contains("upstream detail"));
    assert!(!app.text().contains(PROVIDER_KEY));
    assert!(!app.text().contains("Tomato soup"));
}

#[tokio::test]
async fn cover_failures_are_told_apart() {
    let provider = serve(
        Router::new()
            .route(
                "/text",
                post(|| async { (StatusCode::BAD_GATEWAY, "bad gateway") }),
            )
            .route("/junk", post(|| async { "not JSON" }))
            .route(
                "/refused",
                post(|| async { Json(json!({"error":{"message":"content policy"}})) }),
            )
            .route("/empty", post(|| async { Json(json!({"data":[]})) }))
            .route(
                "/slow",
                post(|| async { std::future::pending::<()>().await }),
            )
            .route(
                "/stalled",
                // The headers arrive, the image does not.
                post(|| async {
                    let never = futures_util::stream::pending::<Result<Vec<u8>, std::io::Error>>();
                    axum::body::Body::from_stream(never)
                }),
            ),
    )
    .await;
    for (endpoint, kind, detail) in [
        (UNREACHABLE.to_owned(), "connection", "refused"),
        (format!("{provider}/text"), "http_status", "bad gateway"),
        (format!("{provider}/junk"), "invalid_output", "expected"),
        (
            format!("{provider}/refused"),
            "invalid_output",
            "content policy",
        ),
        (format!("{provider}/empty"), "invalid_output", "no image"),
        (format!("{provider}/slow"), "timeout", "timed out"),
        (format!("{provider}/stalled"), "timeout", "timed out"),
    ] {
        let app = Logged::start(&endpoint).await;
        let generator = Generator::with_test_endpoint(PROVIDER_KEY.into(), None, None, &endpoint)
            .unwrap()
            .with_timeout(std::time::Duration::from_millis(500));
        assert!(generator.generate("drf_x", "Soup").await.is_err());
        let failed = &app.entries("cover generation failed")[0];
        assert_eq!(failed["level"], "ERROR");
        assert_eq!(failed["kind"], kind, "{failed}");
        assert!(failed.to_string().contains(detail), "{failed}");
    }
}

#[tokio::test]
async fn a_client_that_disconnects_is_logged() {
    let provider = serve(Router::new().route(
        "/images",
        post(|| async { std::future::pending::<()>().await }),
    ))
    .await;
    let app = Logged::start(&format!("{provider}/images")).await;
    let draft = app.draft().await;
    let impatient = app
        .client
        .post(format!("{}/mcp", app.url))
        .bearer_auth(SECRET)
        .timeout(std::time::Duration::from_millis(300))
        .json(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"generate_cover",
            "arguments":{"draft_id":draft["id"],"expected_revision":1,"dish_description":"Soup"}}}),
        )
        .send()
        .await;
    assert!(impatient.unwrap_err().is_timeout());
    for _ in 0..50 {
        if !app.entries("abandoned").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let abandoned = &app.entries("abandoned")[0];
    assert_eq!(abandoned["level"], "WARN");
    assert_eq!(abandoned["span"]["tool"], "generate_cover");
    let started = &app.entries("cover generation started")[0];
    assert_eq!(
        abandoned["span"]["request_id"],
        started["span"]["request_id"]
    );
}

#[tokio::test]
async fn logs_need_a_token_and_reject_bad_filters() {
    let app = Logged::start(UNREACHABLE).await;
    let anonymous = app
        .client
        .post(format!("{}/mcp", app.url))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_logs"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let latest = content(&app.call("get_logs", json!({"limit":1})).await);
    assert_eq!(latest["entries"].as_array().unwrap().len(), 1);
    assert_eq!(latest["has_more"], true);
    for bad in [
        json!({"level":"loud"}),
        json!({"since":"yesterday"}),
        json!({"path":"/etc"}),
    ] {
        let result = app.call("get_logs", bad.clone()).await;
        assert_eq!(result["isError"], true, "{bad}");
    }
}
