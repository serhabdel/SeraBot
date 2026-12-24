//! The PC screen in a turn: one untrusted picture in the request, none in the
//! database (0.75.5).

use super::*;
use crate::computer_control::{EARLIER_SCREEN_OMITTED, register_computer_tools};
use crate::local_relay::{LocalRelay, RelayResult};
use base64::Engine as _;
use std::time::Duration;

const TYPED: &str = "synthetic-typed-words";

fn picture(tag: &str) -> String {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend_from_slice(tag.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn call(id: &str, tool: &str, args: Value) -> Value {
    json!({"id": id, "type": "function",
           "function": {"name": tool, "arguments": args.to_string()}})
}

fn asks(calls: Vec<Value>) -> Value {
    json!({"choices": [{
        "message": {"role": "assistant", "content": null, "tool_calls": calls},
        "finish_reason": "tool_calls"
    }]})
}

fn says(text: &str) -> Value {
    json!({"choices": [{
        "message": {"role": "assistant", "content": text}, "finish_reason": "stop"
    }]})
}

fn setup_computer(uri: &str, provider_kind: Option<&str>) -> (Runtime, Store, Arc<LocalRelay>) {
    let mut config = Config::default();
    config.llm.data_egress_approved = true;
    config.llm.base_url = uri.into();
    config.llm.model = "test".into();
    config.memory.auto_extract = false;
    config.base_dir = std::env::current_dir().unwrap();
    // A named provider of the given kind — the id `default` is reserved for
    // [llm] — with the bot routed through it, so the turn's model connection
    // has that kind.
    let mut route = None;
    if let Some(kind) = provider_kind {
        config.llm.providers.insert(
            "noimages".into(),
            crate::config::ProviderConfig {
                base_url: uri.into(),
                api_key_secret: "test_key".into(),
                models: vec!["test".into()],
                data_egress_approved: true,
                kind: kind.into(),
                ..Default::default()
            },
        );
        route = Some(crate::config::BotRoute {
            provider: "noimages".into(),
            model: "test".into(),
            thinking: None,
            account: None,
        });
    }
    let config = Arc::new(config);
    let store = Store::open(
        std::env::temp_dir().join(format!("serabot-screen-{}.db", uuid::Uuid::new_v4())),
        384,
        5000,
    )
    .unwrap();
    let relay = LocalRelay::new();
    let policy = Arc::new(crate::policy::Policy::empty());
    let mut registry = ToolRegistry::default();
    register_computer_tools(&mut registry, relay.clone(), store.clone(), policy.clone()).unwrap();
    let gateway = Gateway::new(store.clone(), policy, registry, 1, false);
    let llm = LlmClient::new(uri, "test", 10, 100)
        .unwrap()
        .with_model("test");
    let mut clients = std::collections::BTreeMap::from([("default".into(), llm)]);
    if route.is_some() {
        clients.insert(
            "noimages".into(),
            LlmClient::new(uri, "test", 10, 100)
                .unwrap()
                .with_model("test"),
        );
    }
    let router = ModelRouter::new(&config.llm, clients).unwrap();
    let mut bot = bot();
    bot.config.tools = vec!["pc_observe".into(), "pc_act".into(), "pc_status".into()];
    bot.config.route = route;
    let runtime = Runtime::new(
        config,
        store.clone(),
        gateway,
        router,
        vec![bot],
        Arc::new(Capture::default()),
        CancellationToken::new(),
    )
    .unwrap()
    .with_computer(relay.clone());
    let report =
        json!({"bot": "main", "mode": "control", "expires_in_secs": 900, "state": "ready"});
    relay
        .report_computer(
            &admin(&store),
            Some(serde_json::from_value(report).unwrap()),
        )
        .unwrap();
    (runtime, store, relay)
}

/// A desktop that answers everything; screens are tagged `screen-1`, ...
fn desktop(relay: Arc<LocalRelay>, user: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut screens = 0;
        loop {
            let Some(request) = relay
                .poll(&user, Vec::new(), Duration::from_secs(5))
                .await
                .unwrap()
            else {
                continue;
            };
            let text = if request.op == "pc_observe" {
                screens += 1;
                json!({"width": 1280, "height": 720, "window": "Notes", "app": "notepad.exe",
                       "observation_id": "o", "jpeg_base64": picture(&format!("screen-{screens}"))})
            } else {
                json!({"status": "verified", "detail": "done"})
            };
            relay.complete(
                &user,
                &request.id,
                RelayResult {
                    ok: true,
                    text: Some(text.to_string()),
                    error: None,
                },
            );
        }
    })
}

/// Every value of every table, as one text.
fn dump(store: &Store, tables: Option<&[&str]>) -> String {
    let connection = store.connection().unwrap();
    let names: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|name| name.unwrap())
        .filter(|name: &String| tables.is_none_or(|only| only.contains(&name.as_str())))
        .collect();
    assert!(!names.is_empty());
    let mut out = String::new();
    for name in names {
        // Virtual tables of extensions that need arguments cannot be listed;
        // their content tables are.
        let Ok(mut statement) = connection.prepare(&format!("SELECT * FROM \"{name}\"")) else {
            continue;
        };
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Ok(Some(row)) = rows.next() {
            for column in 0..columns {
                match row.get_ref(column).unwrap() {
                    rusqlite::types::ValueRef::Text(bytes)
                    | rusqlite::types::ValueRef::Blob(bytes) => {
                        out.push_str(&String::from_utf8_lossy(bytes));
                        out.push('\n');
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

fn images(body: &Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter_map(|part| part["image_url"]["url"].as_str())
        .map(str::to_owned)
        .collect()
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect()
}

#[tokio::test]
async fn only_the_newest_screen_is_sent_and_none_is_stored() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(Sequence::new(vec![
            // The screen belongs to a batch: the picture follows both results.
            asks(vec![
                call("c1", "pc_observe", json!({})),
                call("c2", "pc_status", json!({})),
            ]),
            asks(vec![call("c3", "pc_observe", json!({}))]),
            says("seen"),
        ]))
        .mount(&server)
        .await;
    let (runtime, store, relay) = setup_computer(&server.uri(), None);
    let user = admin(&store);
    let desktop = desktop(relay.clone(), user.clone());
    runtime
        .submit_text(&user, "owner", "look at it", None)
        .unwrap();
    let task = store.claim_task("test", 30).unwrap().unwrap();
    let task_id = task.id.clone();
    runtime.process_task(task).await.unwrap();
    desktop.abort();

    let bodies = bodies(&server).await;
    assert_eq!(bodies.len(), 3);
    assert!(images(&bodies[0]).is_empty());
    let first = images(&bodies[1]);
    assert_eq!(first.len(), 1);
    assert!(first[0].ends_with(&picture("screen-1")));
    let messages = bodies[1]["messages"].as_array().unwrap();
    let roles: Vec<_> = messages[messages.len() - 4..]
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["assistant", "tool", "tool", "user"]);
    assert!(
        messages
            .last()
            .unwrap()
            .to_string()
            .contains("UNTRUSTED SCREEN CONTENT")
    );
    let second = images(&bodies[2]);
    assert_eq!(second.len(), 1);
    assert!(second[0].ends_with(&picture("screen-2")));
    let text = bodies[2].to_string();
    assert_eq!(text.matches(EARLIER_SCREEN_OMITTED).count(), 1);
    assert!(!text.contains(&picture("screen-1")));

    let stored = dump(&store, None);
    assert!(stored.contains("1280 x 720"), "the turn itself is stored");
    for tag in ["screen-1", "screen-2"] {
        assert!(!stored.contains(&picture(tag)));
        assert!(!stored.contains(tag));
    }
    // Nothing is left in memory once the turn is over.
    let turn = store.get_turn_by_task(&user, &task_id).unwrap().unwrap();
    assert!(relay.screen_for(&user, &turn.id).is_none());
}

#[tokio::test]
async fn the_screen_survives_an_approval_and_typed_text_stays_in_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(Sequence::new(vec![
            asks(vec![call("c1", "pc_observe", json!({}))]),
            asks(vec![call(
                "c2",
                "pc_act",
                json!({"action": {"text": TYPED}}),
            )]),
            says("done"),
        ]))
        .mount(&server)
        .await;
    let (runtime, store, relay) = setup_computer(&server.uri(), None);
    let user = admin(&store);
    let desktop = desktop(relay.clone(), user.clone());
    runtime
        .submit_text(&user, "owner", "write it", None)
        .unwrap();
    let task = store.claim_task("test", 30).unwrap().unwrap();
    runtime.process_task(task).await.unwrap();
    let approvals = store.list_pending_approvals(&user, 10).unwrap();
    assert_eq!(approvals.len(), 1);
    assert!(approvals[0].summary.contains(TYPED));
    runtime
        .handle_approval(&user, &approvals[0].id, Decision::Once)
        .await
        .unwrap();
    let resume = store.claim_task("test", 30).unwrap().unwrap();
    runtime.process_task(resume).await.unwrap();
    desktop.abort();

    let bodies = bodies(&server).await;
    assert_eq!(bodies.len(), 3);
    assert_eq!(images(&bodies[2]).len(), 1);
    let stored = dump(&store, None);
    assert!(!stored.contains(&picture("screen-1")));
    // The approval, its action and the turn need the text. The ledger, the
    // events and the chat do not have it.
    assert!(dump(&store, Some(&["actions"])).contains(TYPED));
    let history = dump(&store, Some(&["audit_log", "events", "messages"]));
    assert!(history.contains("\"kind\":\"text\""));
    assert!(!history.contains(TYPED));
}

#[tokio::test]
async fn a_screen_whose_session_ended_is_not_sent() {
    let server = MockServer::start().await;
    let (runtime, store, relay) = setup_computer(&server.uri(), None);
    let user = admin(&store);
    let desktop = desktop(relay.clone(), user.clone());
    let context = ToolContext {
        user_id: user.clone(),
        actor: user.clone(),
        bot: "main".into(),
        task_id: None,
        turn_id: Some("turn-1".into()),
        conversation_id: None,
        allowed_tools: ["pc_observe".to_owned()].into(),
        require_approval: Default::default(),
    };
    let crate::gateway::ToolOutcome::Completed(output) = runtime
        .gateway
        .execute("pc_observe", json!({}), &context)
        .await
        .unwrap()
    else {
        panic!()
    };
    desktop.abort();
    let messages = vec![
        LlmMessage::user("look"),
        LlmMessage {
            role: Role::Tool,
            content: Some(output.content),
            name: Some("pc_observe".into()),
            tool_call_id: Some("c1".into()),
            ..LlmMessage::default()
        },
    ];
    let mut outgoing = messages.clone();
    runtime.attach_screen(&user, "turn-1", &mut outgoing);
    assert_eq!(outgoing.len(), 3);
    // Another turn, and this turn after a stop, get the short note only.
    for turn in ["turn-2", "turn-1"] {
        if turn == "turn-1" {
            assert!(relay.stop_computer(&user));
        }
        let mut outgoing = messages.clone();
        runtime.attach_screen(&user, turn, &mut outgoing);
        assert_eq!(outgoing.len(), 2);
        assert_eq!(outgoing[1].content.as_deref(), Some(EARLIER_SCREEN_OMITTED));
    }
}

#[tokio::test]
async fn a_connection_without_images_gets_a_clear_error_and_the_pc_is_not_asked() {
    for kind in ["claude-agent-sdk", "kiro"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(Sequence::new(vec![
                asks(vec![call("c1", "pc_observe", json!({}))]),
                says("cannot see"),
            ]))
            .mount(&server)
            .await;
        let (runtime, store, relay) = setup_computer(&server.uri(), Some(kind));
        let user = admin(&store);
        runtime
            .submit_text(&user, "owner", "look at it", None)
            .unwrap();
        let task = store.claim_task("test", 30).unwrap().unwrap();
        runtime.process_task(task).await.unwrap();
        let bodies = bodies(&server).await;
        assert_eq!(bodies.len(), 2, "{kind}");
        assert!(bodies[1].to_string().contains("cannot take pictures"));
        assert!(images(&bodies[1]).is_empty());
        assert!(
            relay
                .poll(&user, Vec::new(), Duration::ZERO)
                .await
                .unwrap()
                .is_none()
        );
    }
}
