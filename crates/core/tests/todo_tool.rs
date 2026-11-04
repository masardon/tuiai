use serde_json::json;
use tuiai_core::protocol::{AgentEvent, TodoItem, TodoStatus};
use tuiai_core::tools::{dispatch, ToolCtx};

fn ctx() -> ToolCtx {
    ToolCtx::new(".".into(), false, 20_000, 30_000)
}

#[tokio::test]
async fn todo_write_replaces_list() {
    let ctx = ctx();
    let first = json!({"todos":[{"content":"one","status":"completed"},{"content":"two","status":"in_progress"}]});
    let res = dispatch(&ctx, "todo_write", &first).await.unwrap();
    assert!(res.text.contains("2 items"));
    assert_eq!(ctx.todos.lock().unwrap().len(), 2);

    let second = json!({"todos":[{"content":"only","status":"pending"}]});
    dispatch(&ctx, "todo_write", &second).await.unwrap();
    let items = ctx.todos.lock().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].content, "only");
    assert_eq!(items[0].status, TodoStatus::Pending);
}

#[tokio::test]
async fn todo_write_rejects_bad_input() {
    let ctx = ctx();
    assert!(dispatch(&ctx, "todo_write", &json!({})).await.is_err());
    assert!(dispatch(&ctx, "todo_write", &json!({"todos":"nope"}))
        .await
        .is_err());
    assert!(dispatch(
        &ctx,
        "todo_write",
        &json!({"todos":[{"content":"","status":"pending"}]})
    )
    .await
    .is_err());
    assert!(dispatch(
        &ctx,
        "todo_write",
        &json!({"todos":[{"content":"x","status":"done"}]})
    )
    .await
    .is_err());
    assert_eq!(ctx.todos.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn todo_write_is_safe_in_plan_mode() {
    assert!(tuiai_core::tools::is_safe_call(
        "todo_write",
        &json!({}),
        false
    ));
    let schemas = tuiai_core::tools::schemas(false);
    assert!(schemas.iter().any(|t| t.name == "todo_write"));
}

#[test]
fn todos_event_serde_round_trip() {
    let ev = AgentEvent::Todos {
        items: vec![TodoItem {
            content: "write the sidebar".into(),
            status: TodoStatus::InProgress,
        }],
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains(r#""type":"todos""#), "got: {s}");
    assert!(s.contains("in_progress"), "got: {s}");
    match serde_json::from_str::<AgentEvent>(&s).unwrap() {
        AgentEvent::Todos { items } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].content, "write the sidebar");
            assert_eq!(items[0].status, TodoStatus::InProgress);
        }
        _ => panic!("wrong variant"),
    }
}
