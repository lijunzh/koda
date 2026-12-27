use super::*;
use koda_core::engine::TurnEndReason;
use koda_core::tools::{OUTSIDE_SANDBOX_TAG, ToolEffect};
use koda_protocol::item::Item;

pub(super) fn sink(
    answers: Option<mpsc::Sender<EngineCommand>>,
) -> (HostSink, mpsc::UnboundedReceiver<Outgoing>) {
    let (events, rx) = mpsc::unbounded_channel();
    let sink = HostSink {
        thread_id: "s1".to_string(),
        events,
        open_requests: OpenRequests::default(),
        statuses: Statuses::default(),
        history: None,
        answers,
        notices: mpsc::channel(8).0,
        state: Mutex::new(SinkState {
            projector: EventProjector::with_request_ids("s1", Arc::default()),
            prompt: None,
            steers: VecDeque::new(),
            kinds: HashMap::new(),
            pending_end: None,
            learned_window: None,
            goal_turn: crate::goal::TurnActivity::default(),
            goal_budget: None,
            elicitations: HashMap::new(),
            agent_approvals: HashMap::new(),
            live_turn: None,
            settings: None,
            last_plan: None,
            last_diff: None,
            last_background: None,
            turn_running: false,
            status: koda_protocol::thread::ThreadStatus::Idle,
            cut: false,
            going_on: false,
            used_before: None,
            used: None,
            children: HashMap::new(),
        }),
    };
    (sink, rx)
}

fn approval(id: &str, effect: ToolEffect, detail: &str) -> EngineEvent {
    EngineEvent::ApprovalRequest {
        id: id.into(),
        tool_call_id: format!("call-{id}"),
        tool_name: "Bash".into(),
        detail: detail.into(),
        command: None,
        preview: None,
        effect,
        allow_for_session: false,
        grant_root: None,
    }
}

/// What the sink sent, without `thread/status/changed`, which the
/// socket tests follow.
fn drain(rx: &mut mpsc::UnboundedReceiver<Outgoing>) -> Vec<Outgoing> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|message| {
            !matches!(
                message,
                Outgoing::Notification(ServerNotification::ThreadStatusChanged(_))
            )
        })
        .collect()
}

fn agent_request(id: Option<&str>, effect: ToolEffect) -> koda_core::approval_flow::AgentApproval {
    koda_core::approval_flow::AgentApproval {
        agent_name: "task".into(),
        agent_id: id.map(str::to_string),
        thread_id: Some("child-thread".into()),
        tool_call_id: "sub-call".into(),
        tool_name: "Write".into(),
        detail: "write a.txt".into(),
        command: None,
        preview: None,
        effect,
        allow_for_session: true,
        grant_root: None,
    }
}

/// A sub-agent's request names it, and its answer goes to it alone,
/// not to the turn: it survives the turn's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_request_names_it_and_gets_its_answer() {
    use koda_core::approval_flow::Approver;
    let (sink, mut events) = sink(None);
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: None,
    };
    let asked = tokio::spawn(async move {
        approver
            .approve(agent_request(Some("a1b2"), ToolEffect::LocalMutation))
            .await
    });
    let request = loop {
        if let Some(Outgoing::Request(ServerRequest::ToolCallApproval { id, params })) =
            drain(&mut events).into_iter().next()
        {
            break (id, params);
        }
        tokio::task::yield_now().await;
    };
    let (id, params) = request;
    let agent = params.agent.expect("names the agent");
    assert_eq!(agent.name, "task");
    assert_eq!(agent.id.as_deref(), Some("a1b2"));
    assert_eq!(params.item_id, "sub-call");
    // A turn ending doesn't withdraw it.
    sink.lock().pending_end = None;
    sink.end_turn(None).await;
    let answer = serde_json::json!({"decision": "acceptForSession"});
    assert!(
        sink.answer(&id, Ok(answer)).is_none(),
        "nothing goes to the turn"
    );
    assert_eq!(
        asked.await.unwrap(),
        Some(ApprovalDecision::ApproveForSession)
    );
    assert!(
        drain(&mut events).iter().any(|m| matches!(
            m,
            Outgoing::Notification(ServerNotification::ServerRequestResolved(r))
                if r.request_id == id
        )),
        "the request is resolved for every client"
    );
}

/// A sub-agent stopped while it waits withdraws its request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_sub_agent_withdraws_its_request() {
    use koda_core::approval_flow::Approver;
    let (sink, mut events) = sink(None);
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: None,
    };
    let asking = tokio::spawn(async move {
        approver
            .approve(agent_request(None, ToolEffect::LocalMutation))
            .await
    });
    let id = loop {
        if let Some(Outgoing::Request(request)) = drain(&mut events).into_iter().next() {
            break request.id().clone();
        }
        tokio::task::yield_now().await;
    };
    asking.abort();
    let _ = asking.await;
    let resolved = drain(&mut events);
    assert!(
        resolved.iter().any(|m| matches!(
            m,
            Outgoing::Notification(ServerNotification::ServerRequestResolved(r))
                if r.request_id == id
        )),
        "{resolved:?}"
    );
    assert!(sink.lock().agent_approvals.is_empty());
}

/// A host no running command reached for is asked about only during a
/// turn, as Codex refuses one with no active turn; with a turn running
/// the question goes to the client, naming no command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unowned_host_is_asked_about_only_during_a_turn() {
    use koda_core::approval_flow::Approver;
    let request = || koda_core::network_approval::NetworkApproval {
        tool_call_id: None,
        command: None,
        host: "example.com".into(),
        port: 443,
        protocol: koda_sandbox::NetworkProtocol::Https,
    };
    let (sink, mut events) = sink(None);
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: None,
    };
    assert_eq!(
        approver.approve_network(request()).await,
        Some(ApprovalDecision::Reject)
    );
    assert!(drain(&mut events).is_empty(), "nothing asked while idle");

    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    let asking = tokio::spawn(async move { approver.approve_network(request()).await });
    let asked = loop {
        let message = events.recv().await.unwrap();
        if let Outgoing::Request(ServerRequest::ToolCallApproval { params, .. }) = message {
            break params;
        }
    };
    assert_eq!(asked.item_id, "");
    assert_eq!(
        asked.command.as_deref(),
        Some("network-access example.com:443")
    );
    assert_eq!(
        asked.network_approval_context.map(|n| n.host).as_deref(),
        Some("example.com")
    );
    asking.abort();
}

/// "Don't ask again" on a network request, Codex's
/// `applyNetworkPolicyAmendment`: the request proposes allowing and refusing
/// the host for good; the answer allowing it runs the connection, and the
/// host is saved in `[sandbox.network.domains]`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dont_ask_again_saves_the_host_for_good() {
    use koda_core::approval_flow::Approver;
    use koda_protocol::item::{NetworkPolicyAmendment, NetworkPolicyRuleAction};
    let dir = tempfile::tempdir().unwrap();
    let file = koda_config::ConfigFile::new(dir.path().join("config.toml"));
    let (sink, mut events) = sink(None);
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: Some(file.clone()),
    };
    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    let asking = tokio::spawn(async move {
        approver
            .approve_network(koda_core::network_approval::NetworkApproval {
                tool_call_id: None,
                command: None,
                host: "saved.example".into(),
                port: 443,
                protocol: koda_sandbox::NetworkProtocol::Https,
            })
            .await
    });
    let (id, asked) = loop {
        if let Outgoing::Request(ServerRequest::ToolCallApproval { id, params }) =
            events.recv().await.unwrap()
        {
            break (id, params);
        }
    };
    let amendment = |action| NetworkPolicyAmendment {
        host: "saved.example".into(),
        action,
    };
    assert_eq!(
        asked.proposed_network_policy_amendments,
        vec![
            amendment(NetworkPolicyRuleAction::Allow),
            amendment(NetworkPolicyRuleAction::Deny)
        ]
    );
    sink.answer(
        &id,
        Ok(
            serde_json::json!({"decision": {"applyNetworkPolicyAmendment": {
                "networkPolicyAmendment": {"host": "saved.example", "action": "allow"}
            }}}),
        ),
    );
    assert_eq!(
        asking.await.unwrap(),
        Some(ApprovalDecision::ApproveForSession)
    );
    let saved = file.load().unwrap().config.sandbox.network.domains;
    assert_eq!(
        saved.get("saved.example"),
        Some(&koda_config::DomainPermission::Allow)
    );
    koda_core::network_approval::remember_hosts([]);
}

/// What was answered for good and can't be saved is said, with why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_for_good_that_isnt_saved_is_said() {
    use koda_core::approval_flow::Approver;
    let dir = tempfile::tempdir().unwrap();
    // Its folder is a file, so nobody can write it, whoever runs the test.
    std::fs::write(dir.path().join("koda"), "").unwrap();
    let (sink, mut events) = sink(None);
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: Some(koda_config::ConfigFile::new(
            dir.path().join("koda/config.toml"),
        )),
    };
    assert!(!approver.save_commands(dir.path(), vec!["git push".into()]));
    let warned = |events: &[Outgoing], what: &str| {
        events.iter().any(|m| {
            matches!(m, Outgoing::Notification(ServerNotification::Warning(w))
                if w.message.contains(&format!("couldn't save {what}")))
        })
    };
    let said = drain(&mut events);
    assert!(
        warned(&said, "the commands allowed in this repository"),
        "{said:?}"
    );

    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    let approver = Arc::new(approver);
    for (action, holds) in [
        (
            "allow",
            "that unsaved.example is always allowed. It is in this",
        ),
        (
            "deny",
            "that unsaved.example is always refused. Koda will ask",
        ),
    ] {
        let asking = Arc::clone(&approver);
        let asking = tokio::spawn(async move {
            asking
                .approve_network(koda_core::network_approval::NetworkApproval {
                    tool_call_id: None,
                    command: None,
                    host: "unsaved.example".into(),
                    port: 443,
                    protocol: koda_sandbox::NetworkProtocol::Https,
                })
                .await
        });
        let id = loop {
            if let Outgoing::Request(ServerRequest::ToolCallApproval { id, .. }) =
                events.recv().await.unwrap()
            {
                break id;
            }
        };
        let answer = serde_json::json!({"decision": {"applyNetworkPolicyAmendment": {
            "networkPolicyAmendment": {"host": "unsaved.example", "action": action}
        }}});
        sink.answer(&id, Ok(answer));
        let decision = asking.await.unwrap();
        let allowed = decision == Some(ApprovalDecision::ApproveForSession);
        assert_eq!(allowed, action == "allow", "{decision:?}");
        let said = drain(&mut events);
        assert!(warned(&said, holds), "{said:?}");
    }
}

/// With nobody to ask (`koda exec`), Koda answers a sub-agent as it does
/// the main agent: commands go ahead where the sandbox holds them, and
/// are refused on a machine with none; an edit that asks (Koda's
/// settings, `.git`), a page WebFetch asks about and
/// destructive actions are refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_nobody_to_ask_a_sub_agent_gets_the_policy_answer() {
    use koda_core::approval_flow::Approver;
    let (sink, mut events) = sink(Some(mpsc::channel(8).0));
    let sink = Arc::new(sink);
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: None,
    };
    let mut command = agent_request(None, ToolEffect::LocalMutation);
    command.tool_name = "Bash".into();
    let command = approver.approve(command).await;
    if koda_core::sandbox::is_available() {
        assert_eq!(command, Some(ApprovalDecision::Approve));
    } else {
        assert!(
            matches!(&command, Some(ApprovalDecision::RejectAuto { reason })
                if reason.contains("no kernel sandbox")),
            "{command:?}"
        );
    }
    let write = approver
        .approve(agent_request(None, ToolEffect::LocalMutation))
        .await;
    assert!(
        matches!(&write, Some(ApprovalDecision::RejectAuto { reason })
            if reason.contains("needs a person's yes")),
        "{write:?}"
    );
    let mut mcp = agent_request(None, ToolEffect::RemoteAction);
    mcp.tool_name = "tracker__close".into();
    let mcp = approver.approve(mcp).await;
    assert!(
        matches!(&mcp, Some(ApprovalDecision::RejectAuto { reason })
            if reason.contains("MCP tool")),
        "{mcp:?}"
    );
    let mut fetch = agent_request(None, ToolEffect::RemoteAction);
    fetch.tool_name = "WebFetch".into();
    let fetch = approver.approve(fetch).await;
    assert!(
        matches!(&fetch, Some(ApprovalDecision::RejectAuto { reason })
            if reason.contains("WebFetch")),
        "{fetch:?}"
    );
    assert!(matches!(
        approver
            .approve(agent_request(None, ToolEffect::Destructive))
            .await,
        Some(ApprovalDecision::RejectAuto { .. })
    ));
    assert!(drain(&mut events).is_empty(), "nothing asked of a client");
}

/// A sub-agent's call refused that way says what was refused, as the
/// main agent's does, and one that asks to leave the sandbox is refused
/// as that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_refused_call_says_what_was_refused() {
    use koda_core::approval_flow::Approver;
    let (sink, mut events) = sink(Some(mpsc::channel(8).0));
    let sink = Arc::new(sink);
    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    // Its run is a turn of its own thread, as every sub-agent's is.
    sink.emit_child(
        "agent",
        EngineEvent::SubAgentThread {
            thread_id: "child".into(),
            agent_name: "explore".into(),
            prompt: "look".into(),
            call_id: Some("agent".into()),
            context_window: 32_000,
        },
    );
    sink.emit_child(
        "agent",
        EngineEvent::ToolCallStart {
            id: "sub-call".into(),
            name: "Bash".into(),
            args: serde_json::json!({"command": "git push", "outside_sandbox": true}),
            is_sub_agent: true,
            preview: None,
        },
    );
    let approver = HostApprover {
        sink: Arc::downgrade(&sink),
        config_file: None,
    };
    let mut request = agent_request(None, ToolEffect::Destructive);
    request.tool_name = "Bash".into();
    request.detail = "git push".into();
    request.command = koda_core::tools::approval_command(
        "Bash",
        &serde_json::json!({"command": "git push", "outside_sandbox": true}),
        std::path::Path::new("/work"),
    );
    let decision = approver.approve(request).await;
    assert!(
        matches!(&decision, Some(ApprovalDecision::RejectAuto { reason })
            if reason.contains("outside the sandbox")),
        "{decision:?}"
    );
    sink.emit_child(
        "agent",
        EngineEvent::ToolCallResult {
            id: "sub-call".into(),
            name: "Bash".into(),
            output: "[auto-rejected]".into(),
            outcome: koda_core::engine::event::ToolOutcome::Declined,
            exit_code: None,
            duration_ms: None,
        },
    );
    let (thread, completed) = drain(&mut events)
        .into_iter()
        .find_map(|message| match message {
            Outgoing::Notification(ServerNotification::ItemCompleted(n))
                if matches!(n.item, koda_protocol::item::Item::ToolCall { .. }) =>
            {
                Some((n.thread_id, n.item))
            }
            _ => None,
        })
        .expect("the call completed");
    assert_eq!(thread, "child", "an item of the sub-agent's own thread");
    let koda_protocol::item::Item::ToolCall { detail, .. } = completed else {
        panic!("{completed:?}");
    };
    assert_eq!(detail.as_deref(), Some("git push"));
}

/// What `koda exec` has always answered, now answered by the host.
#[test]
fn with_nobody_to_ask_koda_answers_by_its_policy() {
    let (tx, mut commands) = mpsc::channel(8);
    let (sink, mut events) = sink(Some(tx));
    assert!(!sink.can_ask(), "nobody can approve a way out");

    sink.emit(approval("a1", ToolEffect::LocalMutation, "write a.txt"));
    sink.emit(approval("a2", ToolEffect::Destructive, "rm -rf build"));
    let outside = format!("{OUTSIDE_SANDBOX_TAG} git push");
    let mut asks_out = approval("a3", ToolEffect::Destructive, &outside);
    if let EngineEvent::ApprovalRequest { command, .. } = &mut asks_out {
        *command = koda_core::tools::approval_command(
            "Bash",
            &serde_json::json!({"command": "git push", "outside_sandbox": true}),
            std::path::Path::new("/work"),
        )
        .map(Box::new);
    }
    sink.emit(asks_out);
    sink.emit(EngineEvent::AskUserRequest {
        id: "q1".into(),
        tool_call_id: "call-q1".into(),
        question: "which file?".into(),
        options: vec![],
    });
    sink.emit(EngineEvent::LoopCapReached {
        id: "c1".into(),
        cap: 200,
        recent_tools: vec![],
    });

    let decision = |command| match command {
        Ok(EngineCommand::ApprovalResponse { decision, .. }) => decision,
        other => panic!("expected an approval, got {other:?}"),
    };
    assert_eq!(decision(commands.try_recv()), ApprovalDecision::Approve);
    assert!(matches!(
        decision(commands.try_recv()),
        ApprovalDecision::RejectAuto { reason } if reason.contains("destructive action")
    ));
    assert!(matches!(
        decision(commands.try_recv()),
        ApprovalDecision::RejectAuto { reason } if reason.contains("outside the sandbox")
    ));
    assert!(matches!(
        commands.try_recv(),
        Ok(EngineCommand::AskUserResponse { ref id, ref answer }) if id == "q1" && answer.is_empty()
    ));
    assert!(matches!(
        commands.try_recv(),
        Ok(EngineCommand::LoopDecision { ref id, action: LoopContinuation::Continue200 })
            if id == "c1"
    ));
    assert!(commands.try_recv().is_err(), "no extra commands");

    // Each request is still sent, and resolved straight after.
    let sent: Vec<_> = drain(&mut events)
        .into_iter()
        .map(|m| match m {
            Outgoing::Request(r) => r.method(),
            Outgoing::Notification(n) => n.method(),
            Outgoing::Joined { .. } => "joined",
            Outgoing::ChildThread { .. } => "child",
        })
        .collect();
    let pairs = ["item/toolCall/requestApproval", "serverRequest/resolved"];
    assert_eq!(sent[..2], pairs);
    assert_eq!(sent.len(), 10, "{sent:?}");
    assert!(sink.open_requests.lock().unwrap().is_empty());
}

#[test]
fn with_a_client_to_ask_the_request_waits() {
    let (sink, mut events) = sink(None);
    assert!(sink.can_ask());
    sink.emit(approval("a1", ToolEffect::LocalMutation, "write a.txt"));
    let sent = drain(&mut events);
    assert!(
        matches!(sent.as_slice(), [Outgoing::Request(_)]),
        "{sent:?}"
    );
    assert_eq!(sink.open_requests.lock().unwrap().len(), 1);
}

/// A turn dropped where it stood after a cancel ends `interrupted`, and
/// says on `turn/completed` that it didn't stop cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_returns_an_error_says_so_on_turn_completed() {
    let (sink, mut events) = sink(None);
    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    sink.emit(EngineEvent::TurnEnd {
        turn_id: "t1".into(),
        reason: TurnEndReason::Cancelled,
    });
    // Held until the turn has returned.
    assert!(drain(&mut events).iter().all(|m| !matches!(
        m,
        Outgoing::Notification(ServerNotification::TurnCompleted(_))
    )));
    sink.end_turn(Some(
        "the turn did not stop within 5s of being cancelled".into(),
    ))
    .await;
    let sent = drain(&mut events);
    let [Outgoing::Notification(ServerNotification::TurnCompleted(done))] = sent.as_slice() else {
        panic!("expected turn/completed, got {sent:?}");
    };
    assert_eq!(done.turn.status, TurnStatus::Interrupted);
    assert_eq!(
        done.turn.error.as_ref().unwrap().message,
        "the turn did not stop within 5s of being cancelled"
    );
}

/// The thread a message is about, as its `threadId` names it.
fn thread_of(message: &Outgoing) -> Option<String> {
    let line: serde_json::Value = serde_json::from_str(&message.to_json().ok()?).ok()?;
    line["params"]["threadId"].as_str().map(str::to_string)
}

fn call_start(id: &str, tool: &str, sub_agent: bool) -> EngineEvent {
    EngineEvent::ToolCallStart {
        id: id.into(),
        name: tool.into(),
        args: serde_json::json!({"agent_name": "explore", "prompt": "look", "file_path": "a.rs"}),
        is_sub_agent: sub_agent,
        preview: None,
    }
}

fn call_end(id: &str, tool: &str) -> EngineEvent {
    EngineEvent::ToolCallResult {
        id: id.into(),
        name: tool.into(),
        output: "ok".into(),
        outcome: koda_core::engine::ToolOutcome::Success,
        exit_code: None,
        duration_ms: Some(1),
    }
}

fn opened(thread: &str, call: Option<&str>) -> EngineEvent {
    EngineEvent::SubAgentThread {
        thread_id: thread.into(),
        agent_name: "explore".into(),
        prompt: "look".into(),
        call_id: call.map(str::to_string),
        context_window: 32_000,
    }
}

/// A blocking sub-agent's run goes out as a turn of its own thread, as a
/// Codex child thread's does: the parent's clients are told of the thread
/// first, its turn has the call's id and its prompt, its calls and usage
/// are its thread's, and the parent's call names the thread as it
/// completes. The parent's turn has none of its steps.
#[test]
fn a_sub_agents_run_is_a_turn_of_its_own_thread() {
    let (sink, mut events) = sink(None);
    sink.emit(EngineEvent::TurnStart {
        turn_id: "t1".into(),
    });
    sink.emit(call_start("call-1", "InvokeAgent", false));
    sink.emit_child(
        "call-1",
        EngineEvent::SubAgentStart {
            agent_name: "explore".into(),
        },
    );
    sink.emit_child("call-1", opened("child", Some("call-1")));
    sink.emit_child("call-1", call_start("read-1", "Read", true));
    sink.emit_child("call-1", call_end("read-1", "Read"));
    sink.emit_child(
        "call-1",
        EngineEvent::ModelUsage {
            usage: koda_core::engine::UsageTotals {
                prompt_tokens: 10,
                ..Default::default()
            },
        },
    );
    sink.emit_child(
        "call-1",
        EngineEvent::SubAgentEnd {
            reason: TurnEndReason::Complete,
        },
    );
    sink.emit(call_end("call-1", "InvokeAgent"));
    let sent = drain(&mut events);

    let told = sent
        .iter()
        .position(|m| {
            matches!(m, Outgoing::ChildThread { thread_id, parent_thread_id }
                if thread_id == "child" && parent_thread_id == "s1")
        })
        .expect("the parent's clients are told of the thread");
    let child: Vec<&Outgoing> = sent
        .iter()
        .filter(|m| thread_of(m).as_deref() == Some("child"))
        .collect();
    assert!(
        sent.iter()
            .position(|m| thread_of(m).as_deref() == Some("child"))
            > Some(told),
        "told first: {sent:#?}"
    );
    let Outgoing::Notification(ServerNotification::TurnStarted(started)) = child[0] else {
        panic!("the run opens a turn: {child:#?}");
    };
    assert_eq!(started.turn.id, "call-1");
    assert!(child.iter().any(|m| matches!(m,
        Outgoing::Notification(ServerNotification::ItemCompleted(done))
            if matches!(&done.item, Item::UserMessage { .. }) && done.turn_id == "call-1")));
    assert!(child.iter().any(|m| matches!(m,
        Outgoing::Notification(ServerNotification::ItemCompleted(done))
            if done.item.id() == "read-1")));
    // Its usage, with the window it runs on, as each Codex thread's.
    assert!(
        child.iter().any(|m| matches!(
            m,
            Outgoing::Notification(ServerNotification::ThreadTokenUsageUpdated(n))
                if n.token_usage.model_context_window == Some(32_000)
        )),
        "{child:#?}"
    );
    let Some(Outgoing::Notification(ServerNotification::TurnCompleted(done))) = child.last() else {
        panic!("the run ends its turn: {child:#?}");
    };
    assert_eq!(
        (done.turn.id.as_str(), done.turn.status),
        ("call-1", TurnStatus::Completed)
    );

    // The parent's own: its call names the thread; none of the run's steps.
    let own: Vec<&Outgoing> = sent
        .iter()
        .filter(|m| thread_of(m).as_deref() == Some("s1"))
        .collect();
    assert!(!own.iter().any(|m| matches!(m,
        Outgoing::Notification(ServerNotification::ItemStarted(n)) if n.item.id() == "read-1")));
    assert!(own.iter().any(|m| matches!(m,
        Outgoing::Notification(ServerNotification::ItemCompleted(n))
            if matches!(&n.item, Item::ToolCall { id, receiver_thread_ids, .. }
                if id == "call-1" && *receiver_thread_ids == vec!["child".to_string()]))));
    // Its usage counts in the thread's totals too, by agent; its window
    // isn't the thread's.
    assert!(own.iter().any(|m| matches!(m,
        Outgoing::Notification(ServerNotification::ThreadTokenUsageUpdated(n))
            if n.token_usage.by_agent.contains_key("explore")
                && n.token_usage.model_context_window.is_none())));
}

/// A background agent's runs outlive the call that started them: each is a
/// turn of its thread with an id of its own.
#[test]
fn a_background_agents_run_has_a_turn_id_of_its_own() {
    let (sink, mut events) = sink(None);
    sink.emit_child("agent-a1", opened("child", None));
    sink.emit_child("agent-a1", call_start("read-1", "Read", true));
    sink.emit_child(
        "agent-a1",
        EngineEvent::SubAgentEnd {
            reason: TurnEndReason::Cancelled,
        },
    );
    let sent = drain(&mut events);
    let turns: Vec<&koda_protocol::turn::Turn> = sent
        .iter()
        .filter_map(|m| match m {
            Outgoing::Notification(ServerNotification::TurnStarted(n))
                if n.thread_id == "child" =>
            {
                Some(&n.turn)
            }
            Outgoing::Notification(ServerNotification::TurnCompleted(n))
                if n.thread_id == "child" =>
            {
                Some(&n.turn)
            }
            _ => None,
        })
        .collect();
    assert_eq!(turns.len(), 2, "{sent:#?}");
    assert_eq!(turns[0].id, turns[1].id);
    assert_ne!(turns[0].id, "agent-a1");
    assert_eq!(turns[1].status, TurnStatus::Interrupted);
    // Not one of the parent's turns.
    assert!(!sent.iter().any(|m| thread_of(m).as_deref() == Some("s1")
        && matches!(
            m,
            Outgoing::Notification(ServerNotification::TurnStarted(_))
        )));
}

/// A request during a turn that needs what the turn holds gets it, as the turn
/// goes on beside it; a turn that ends meanwhile has its result kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_goes_on_beside_a_request() {
    let store = tokio::sync::Mutex::new(());
    let step = tokio::sync::Notify::new();
    let mut turn = Box::pin(async {
        let write = store.lock().await;
        step.notified().await;
        drop(write);
        "done"
    });
    // The turn has begun to write.
    assert!(futures_util::poll!(&mut turn).is_pending());
    step.notify_one();
    let request = async {
        let _ = store.lock().await;
    };
    let limit = std::time::Duration::from_secs(20);
    let ended = tokio::time::timeout(limit, beside(&mut turn, request)).await;
    let ended = ended.expect("the request waits for a turn that can't go on");
    let result = match ended {
        Some(result) => result,
        None => turn.await,
    };
    assert_eq!(result, "done");
}
