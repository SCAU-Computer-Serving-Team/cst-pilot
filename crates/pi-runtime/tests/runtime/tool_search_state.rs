use pi_ai::StopReason;
use pi_ai::faux::{
    FauxResponseStep, create_faux_provider, faux_assistant_message, faux_text_message,
    faux_tool_call,
};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, create_agent_session,
};
use pi_session::{
    ForkSessionOptions, InlineExtension, NavigateTreeOptions, SessionManager, ToolDefinition,
    ToolExposure,
};
use serde_json::json;
use std::sync::Arc;

fn deferred() -> ToolDefinition {
    ToolDefinition::new(
        "mcp__docs__search",
        "search",
        "Search documentation",
        json!({"type":"object"}),
        Arc::new(|_, _, _, _, _| Box::pin(async { Ok(pi_agent::AgentToolResult::text("found")) })),
    )
    .with_exposure(ToolExposure::Deferred)
}

#[tokio::test]
async fn searched_tool_selection_survives_tree_fork_resume_and_delayed_inventory() {
    let root = std::env::temp_dir().join(format!("pi-tool-state-{}", pi_ai::uuid_v7()));
    std::fs::create_dir_all(&root).unwrap();
    let faux = create_faux_provider();
    faux.set_responses([
        FauxResponseStep::Static(faux_text_message("before searching")),
        FauxResponseStep::Static(faux_assistant_message(
            vec![faux_tool_call(
                "tool_search",
                json!({"query":"mcp__docs__search"})
                    .as_object()
                    .unwrap()
                    .clone(),
                Some("search1".to_owned()),
            )],
            Some(StopReason::ToolUse),
        )),
        FauxResponseStep::Dynamic(Arc::new(|context, _, _| {
            assert!(
                pi_ai::get_current_tools(context.messages())
                    .iter()
                    .any(|tool| tool.name == "mcp__docs__search")
            );
            faux_text_message("tool available on next model call")
        })),
    ]);
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let inventory: pi_session::ExtensionFactory =
        Arc::new(|| Ok(Box::new(InlineExtension::new("test:inventory", |_| Ok(())))));
    let make_options = |manager| CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root.join("agent")),
        model: Some(faux.model.clone()),
        model_runtime: Some(runtime.clone()),
        extension_factories: vec![inventory.clone()],
        session_manager: Some(manager),
        ..Default::default()
    };
    let session = create_agent_session(make_options(
        SessionManager::create(root.to_string_lossy(), root.join("sessions"), None).unwrap(),
    ))
    .await
    .unwrap()
    .session;
    let api = session.extension_runner().runtime();
    api.replace_extension_tools("test:inventory", vec![deferred()])
        .unwrap();
    let mut active = api.get_active_tools().unwrap();
    active.push("tool_search".to_owned());
    api.set_active_tools(active).unwrap();
    session.prompt("before", None).await.unwrap();
    let before = session.with_session_manager(|sm| sm.get_leaf_id().unwrap().to_owned());
    session
        .prompt("find documentation tool", None)
        .await
        .unwrap();
    let selected = session.with_session_manager(|sm| sm.get_leaf_id().unwrap().to_owned());
    assert!(
        session
            .get_active_tool_names()
            .contains(&"mcp__docs__search".to_owned())
    );
    let nav_options = || NavigateTreeOptions {
        summarize: false,
        custom_instructions: None,
        replace_instructions: false,
        label: None,
    };
    session.navigate_tree(&before, nav_options()).await.unwrap();
    assert!(
        !session
            .get_active_tool_names()
            .contains(&"mcp__docs__search".to_owned())
    );
    session
        .navigate_tree(&selected, nav_options())
        .await
        .unwrap();
    assert!(
        session
            .get_active_tool_names()
            .contains(&"mcp__docs__search".to_owned())
    );
    assert!(
        session
            .fork(
                &selected,
                ForkSessionOptions {
                    position: Some("at".to_owned())
                }
            )
            .await
            .unwrap()
    );
    assert!(
        session
            .get_active_tool_names()
            .contains(&"mcp__docs__search".to_owned())
    );
    let file = session.session_file().unwrap();
    session.shutdown().await.unwrap();
    drop(api);
    drop(session);
    let manager = SessionManager::open_existing(&file, None, None).unwrap();
    let resumed = create_agent_session(make_options(manager))
        .await
        .unwrap()
        .session;
    let api = resumed.extension_runner().runtime();
    assert!(
        !resumed
            .get_all_tools()
            .iter()
            .any(|tool| tool.name == "mcp__docs__search")
    );
    assert!(
        api.get_requested_tools()
            .unwrap()
            .contains(&"mcp__docs__search".to_owned())
    );
    // A model boundary while the server is absent may remove its declaration, not the selection intent.
    faux.set_responses([FauxResponseStep::Static(faux_text_message(
        "server is reconnecting",
    ))]);
    resumed
        .prompt("continue while reconnecting", None)
        .await
        .unwrap();
    let absent_file = resumed.session_file().unwrap();
    resumed.shutdown().await.unwrap();
    drop(api);
    drop(resumed);
    let resumed = create_agent_session(make_options(
        SessionManager::open_existing(&absent_file, None, None).unwrap(),
    ))
    .await
    .unwrap()
    .session;
    let api = resumed.extension_runner().runtime();
    assert!(
        api.get_requested_tools()
            .unwrap()
            .contains(&"mcp__docs__search".to_owned())
    );
    // A helper activation during asynchronous startup must retain the selected unavailable tool.
    let mut desired = api.get_requested_tools().unwrap();
    desired.push("codemode".to_owned());
    api.set_active_tools(desired).unwrap();
    api.replace_extension_tools("test:inventory", vec![deferred()])
        .unwrap();
    assert!(
        resumed
            .get_active_tool_names()
            .contains(&"mcp__docs__search".to_owned())
    );
    // An intentionally empty loadout stays empty across registry refresh.
    api.set_active_tools(Vec::new()).unwrap();
    api.refresh_tools().unwrap();
    assert!(api.get_active_tools().unwrap().is_empty());
    resumed.shutdown().await.unwrap();
    drop(api);
    drop(resumed);
    std::fs::remove_dir_all(root).unwrap();
}

mod bm25_contract {
    use pi_agent::{AgentTool, AgentToolResult};
    use pi_ai::JsonValue;
    use pi_runtime::{Bm25Ranker, ToolRanker, create_tool_search_document, tokenize};
    use pi_session::ToolNamespace;
    use serde_json::json;
    use std::sync::Arc;

    fn stub_agent_tool(name: &str, description: &str, properties: JsonValue) -> AgentTool {
        AgentTool::new(
            name.to_owned(),
            name.to_owned(),
            description.to_owned(),
            json!({
                "type": "object",
                "properties": properties,
            }),
            Arc::new(|_, _, _, _| {
                Box::pin(async move {
                    Ok(AgentToolResult {
                        content: Vec::new(),
                        details: JsonValue::Null,
                        structured_content: None,
                        usage: None,
                        is_error: false,
                        terminate: None,
                    })
                })
            }),
        )
    }

    #[test]
    fn tool_search_tokenize_and_bm25_ranker_match_upstream_semantics() {
        assert_eq!(
            tokenize("listIssues for the GitHub_repo"),
            vec!["list", "issue", "git", "hub", "repo"]
        );
        assert_eq!(
            tokenize("searches queries HTTPServer"),
            vec!["search", "query", "http", "server"]
        );
        assert_eq!(
            tokenize("repo.issues/search:queries"),
            vec!["repo", "issue", "search", "query"]
        );
        assert_eq!(tokenize("CAFÉ cafe\u{0301}"), vec!["café", "café"]);
        assert!(tokenize(" \t，。!? 😀 ").is_empty());

        let tools = [
            stub_agent_tool(
                "mcp__github__list_issues",
                "List issues in a repository.",
                json!({ "state": { "type": "string", "description": "open or closed" } }),
            ),
            stub_agent_tool(
                "mcp__github__create_pull_request",
                "Open a pull request.",
                json!({}),
            ),
            stub_agent_tool(
                "mcp__linear__search_issues",
                "Search Linear issues by text.",
                json!({}),
            ),
            stub_agent_tool("mcp__docs__search", "Search the documentation.", json!({})),
        ];
        let documents: Vec<_> = tools
            .iter()
            .map(|t| create_tool_search_document(&t.name, &t.description, t.parameters(), None))
            .collect();

        let ranker = Bm25Ranker::default();
        let issue_names: Vec<_> = ranker
            .rank("issue", &documents, 8)
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(
            issue_names,
            vec!["mcp__linear__search_issues", "mcp__github__list_issues"]
        );
        assert_eq!(
            ranker.rank("pull requests", &documents, 8)[0].name,
            "mcp__github__create_pull_request"
        );
        assert_eq!(ranker.rank("search", &documents, 1).len(), 1);
        assert_eq!(
            ranker
                .rank("closed", &documents, 8)
                .into_iter()
                .map(|m| m.name)
                .collect::<Vec<_>>(),
            vec!["mcp__github__list_issues"]
        );

        for (description, query) in [
            ("搜索仓库问题", "问题"),
            ("文書を検索", "検索"),
            ("문서 검색", "검색"),
            ("ค้นหาเอกสาร", "เอกสาร"),
            ("Поиск документов", "документов"),
            ("البحث عن الملفات", "الملفات"),
            ("फ़ाइल खोजें", "खोजें"),
            ("Rechercher un café", "cafe\u{0301}"),
        ] {
            let localized = create_tool_search_document("localized", description, &json!({}), None);
            let mut docs = documents.clone();
            docs.push(localized);
            let matches = ranker.rank(query, &docs, 8);
            assert_eq!(matches.len(), 1, "failed query {query} on {description}");
            assert_eq!(matches[0].name, "localized");
        }

        assert!(ranker.rank("kubernetes", &documents, 8).is_empty());
        assert!(ranker.rank("the", &documents, 8).is_empty());

        // Exact name priority (#11331)
        let named = vec![
            create_tool_search_document(
                "mcp__app__queue_read",
                "Read a queued message of this thread.",
                &json!({}),
                None,
            ),
            create_tool_search_document(
                "mcp__dev-app__thread_read",
                "Read durable state and a paginated timeline from any thread. The default view returns user messages, assistant messages and plans. Continue with afterPosition until hasMore is false.",
                &json!({}),
                None,
            ),
        ];
        for q in [
            "thread_read",
            "dev_app__thread_read",
            "mcp__dev-app__thread_read",
            "Thread_Read",
            "thread read",
        ] {
            assert_eq!(
                ranker
                    .rank(q, &named, 1)
                    .into_iter()
                    .map(|m| m.name)
                    .collect::<Vec<_>>(),
                vec!["mcp__dev-app__thread_read"]
            );
        }

        // Whole local name bonus & coverage priority
        let peekaboo_ns = ToolNamespace {
            name: "mcp__peekaboo".to_owned(),
            aliases: Vec::new(),
            description: None,
            instructions: Some("Peekaboo controls macOS apps by app name.".to_owned()),
        };
        let peekaboo_docs = vec![
            create_tool_search_document(
                "mcp__peekaboo__see",
                "Capture the app window of the peekaboo app and describe the app.",
                &json!({}),
                Some(&peekaboo_ns),
            ),
            create_tool_search_document(
                "mcp__peekaboo__app",
                "Launch, quit, relaunch, focus, hide, or switch applications.",
                &json!({}),
                Some(&peekaboo_ns),
            ),
            create_tool_search_document(
                "mcp__peekaboo__window",
                "Move, resize, or close a window of an app.",
                &json!({}),
                Some(&peekaboo_ns),
            ),
            create_tool_search_document(
                "mcp__peekaboo__image",
                "Take a screenshot of the screen, an app, or a window.",
                &json!({}),
                Some(&peekaboo_ns),
            ),
        ];
        assert_eq!(
            ranker.rank("peekaboo app", &peekaboo_docs, 1)[0].name,
            "mcp__peekaboo__app"
        );
        assert_eq!(
            ranker.rank("screenshot window", &peekaboo_docs, 1)[0].name,
            "mcp__peekaboo__image"
        );
        assert_eq!(
            ranker.rank("window", &peekaboo_docs, 1)[0].name,
            "mcp__peekaboo__window"
        );
    }
}
