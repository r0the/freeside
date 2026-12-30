use std::env;

use anyhow::Result;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde_json::{Value, json};

#[derive(Clone)]
struct FakeState {
    model: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut port = 8001_u16;
    let mut model = "default".to_string();
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--port" => {
                port = args.next().expect("missing port").parse()?;
            }
            "--served-model-name" => {
                model = args.next().expect("missing served model name");
            }
            _ => {}
        }
    }

    let app = Router::new()
        .route("/ready", get(|| async { "ok" }))
        .route("/v1/chat/completions", post(completions))
        .with_state(FakeState { model });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn completions(State(state): State<FakeState>, Json(request): Json<Value>) -> Json<Value> {
    Json(json!({
        "model": state.model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "fake response"}
        }],
        "echo": request
    }))
}
