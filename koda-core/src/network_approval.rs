//! Asking about a host that isn't on the egress proxy's allow-list, as
//! Codex's managed proxy does (`core/src/tools/network_approval.rs`).
//!
//! A sandboxed command reaches the network only through the session's
//! proxies. A host on the allow-list goes through; for any other, the proxy
//! asks here, and this asks the person through the session's
//! [`Approver`](crate::approval_flow::Approver), with the host (Codex's `networkApprovalContext`). As in
//! Codex:
//!
//! - **"Yes"** lets this connection through. The next one asks again.
//!   Connections waiting on the same question share its answer.
//! - **"Yes, for this session"** lets every later connection to the host,
//!   on that protocol and port, through (`ApprovedForSession`).
//! - **"No"** refuses the connection and stops the command that opened it;
//!   the model is told the user denied the network access, and the reason
//!   if they typed one.
//! - **Which command asks:** the one running, when exactly one is. With
//!   none running (a background process, say) the question names no
//!   command; the client refuses it when no turn is running. With several,
//!   the connection is refused without asking, since stopping one of them
//!   would be a guess.
//! - **While it asks,** the command's time limit stands still
//!   (`CallRegistration::asking`), as in Codex, whose elicitations pause
//!   command timeouts (`core/src/elicitation.rs`).
//!
//! With nobody to ask (a headless run), the host is refused and the
//! command goes on without it.
//!
//! - **"Don't ask again"** (Codex's network policy amendment): the host
//!   saves to `[sandbox.network.domains]`, read by sessions that start
//!   later, and [`remember_hosts`](crate::network_approval::remember_hosts) gives it to every session running in this
//!   process at once, as Codex adds it to the running proxy
//!   (`apply_network_rule_and_persist`). Allowed for every port; refused
//!   without asking.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use koda_sandbox::{HostAsker, NetworkProtocol};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::approval_flow::Approver;
use crate::engine::ApprovalDecision;

/// Hosts allowed (`true`) or refused (`false`) for good since this process
/// started: `[sandbox.network.domains]` as the host last wrote it.
fn remembered() -> &'static RwLock<HashMap<String, bool>> {
    static HOSTS: OnceLock<RwLock<HashMap<String, bool>>> = OnceLock::new();
    HOSTS.get_or_init(Default::default)
}

/// Replace what every session in the process knows of the hosts allowed or
/// refused for good, after `[sandbox.network.domains]` was written. Hosts
/// are lowercased.
pub fn remember_hosts(hosts: impl IntoIterator<Item = (String, bool)>) {
    if let Ok(mut known) = remembered().write() {
        *known = hosts
            .into_iter()
            .map(|(host, allow)| (host.to_ascii_lowercase(), allow))
            .collect();
    }
}

/// Whether `host` was allowed or refused for good since the process started.
fn remembered_host(host: &str) -> Option<bool> {
    remembered().read().ok()?.get(host).copied()
}

/// A request to reach a host that isn't on the allow-list.
#[derive(Debug, Clone)]
pub struct NetworkApproval {
    /// The command's tool call, when one command is running.
    pub tool_call_id: Option<String>,
    /// The command, when one command is running.
    pub command: Option<String>,
    /// The host, lowercased, without its port.
    pub host: String,
    /// The port.
    pub port: u16,
    /// How the connection came in.
    pub protocol: NetworkProtocol,
}

/// A running command the proxy's connections may belong to.
struct ActiveCall {
    tool_call_id: String,
    command: String,
    /// Cancelled when the command ends: a question still open for it is
    /// withdrawn.
    ended: CancellationToken,
    /// Cancelled when the user refuses a host the command reached for: the
    /// command is stopped. [`Self::refused`] says which host, and why.
    stop: CancellationToken,
    refused: Mutex<Option<Refusal>>,
    /// How many questions are open for it.
    asking: watch::Sender<usize>,
}

/// A host the user refused.
#[derive(Clone, Default)]
struct Refusal {
    /// The host and port.
    target: String,
    /// The reason they typed, if any.
    feedback: Option<String>,
}

impl Refusal {
    /// What the model is told of the command it stopped.
    fn message(&self) -> String {
        let target = &self.target;
        let told =
            format!("The user denied network access to {target}, so the command was stopped.");
        match &self.feedback {
            Some(feedback) => format!("{told} Their feedback: {feedback}"),
            None => format!("{told} Don't retry it; do without that host, or ask the user."),
        }
    }
}

/// One of a command's questions, open while this is held.
struct Asking<'a>(&'a ActiveCall);

impl<'a> Asking<'a> {
    fn of(call: &'a ActiveCall) -> Self {
        call.asking.send_modify(|open| *open += 1);
        Self(call)
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.asking.send_modify(|open| *open -= 1);
    }
}

/// The session's answers about hosts off the allow-list, and the commands
/// running now. Shared by the session's proxies (as their [`HostAsker`])
/// and its tool registry, which registers each sandboxed command.
#[derive(Default)]
pub struct NetworkApprovals {
    /// Hosts allowed for the session, by [`host_key`].
    session_hosts: Mutex<HashSet<String>>,
    calls: Mutex<HashMap<u64, Arc<ActiveCall>>>,
    /// Questions being asked, by command and [`host_key`]: a connection
    /// to the same host meanwhile waits for the same answer.
    pending: Mutex<HashMap<String, watch::Receiver<Option<bool>>>>,
    next: AtomicU64,
    approver: RwLock<Option<Arc<dyn Approver>>>,
}

impl std::fmt::Debug for NetworkApprovals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkApprovals").finish_non_exhaustive()
    }
}

/// The key a host is allowed under, as Codex's `HostApprovalKey`: the
/// host, the protocol and the port.
fn host_key(host: &str, port: u16, protocol: NetworkProtocol) -> String {
    let protocol = match protocol {
        NetworkProtocol::Https => "https",
        NetworkProtocol::Socks5Tcp => "socks5-tcp",
    };
    format!("{protocol}://{host}:{port}")
}

/// While held, the command it names is running.
pub struct CallRegistration {
    approvals: Arc<NetworkApprovals>,
    id: u64,
    call: Arc<ActiveCall>,
}

impl CallRegistration {
    /// How many questions are open for the command: while there are any, it
    /// waits for the user, and its time limit for them.
    pub fn asking(&self) -> watch::Receiver<usize> {
        self.call.asking.subscribe()
    }

    /// Run the command's `work` until it ends or the user refuses a host it
    /// reached for, which stops it. A refusal decides the result however
    /// the command ended: `Err` with what to tell the model.
    ///
    /// As Codex records a denial as the call's outcome and applies it once
    /// the process has ended (`finish_deferred_network_approval`). Racing
    /// the two let the command's own exit win: refused, `curl …; echo done`
    /// fails at once and finishes, and when both were ready the model was
    /// told the command succeeded.
    pub async fn watch<T>(&self, work: impl std::future::Future<Output = T>) -> Result<T, String> {
        let ran = tokio::select! {
            ran = work => Some(ran),
            () = self.call.stop.cancelled() => None,
        };
        match (self.refusal(), ran) {
            (None, Some(ran)) => Ok(ran),
            (refusal, _) => Err(refusal.unwrap_or_default().message()),
        }
    }

    /// The host this command reached for that the user refused, if any.
    fn refusal(&self) -> Option<Refusal> {
        if !self.call.stop.is_cancelled() {
            return None;
        }
        let refused = self.call.refused.lock().ok();
        Some(refused.and_then(|r| r.clone()).unwrap_or_default())
    }
}

impl Drop for CallRegistration {
    fn drop(&mut self) {
        if let Ok(mut calls) = self.approvals.calls.lock() {
            calls.remove(&self.id);
        }
        self.call.ended.cancel();
    }
}

impl NetworkApprovals {
    /// Where questions go: the session's client.
    pub fn set_approver(&self, approver: Arc<dyn Approver>) {
        if let Ok(mut slot) = self.approver.write() {
            *slot = Some(approver);
        }
    }

    /// Note that `command` (tool call `tool_call_id`) runs until the
    /// returned registration drops.
    pub fn register(self: &Arc<Self>, tool_call_id: &str, command: &str) -> CallRegistration {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let call = Arc::new(ActiveCall {
            tool_call_id: tool_call_id.to_string(),
            command: command.to_string(),
            ended: CancellationToken::new(),
            stop: CancellationToken::new(),
            refused: Mutex::new(None),
            asking: watch::Sender::new(0),
        });
        if let Ok(mut calls) = self.calls.lock() {
            calls.insert(id, Arc::clone(&call));
        }
        CallRegistration {
            approvals: Arc::clone(self),
            id,
            call,
        }
    }

    fn allowed_for_session(&self, key: &str) -> bool {
        self.session_hosts
            .lock()
            .is_ok_and(|hosts| hosts.contains(key))
    }

    /// The command a connection belongs to: `Ok(None)` with none running,
    /// `Err` with more than one.
    fn owner(&self) -> Result<Option<Arc<ActiveCall>>, ()> {
        let calls = self.calls.lock().map_err(|_| ())?;
        match calls.len() {
            0 => Ok(None),
            1 => Ok(calls.values().next().cloned()),
            _ => Err(()),
        }
    }

    /// Ask the person, for `owner` if there is one.
    async fn ask(
        &self,
        owner: Option<&Arc<ActiveCall>>,
        key: &str,
        host: &str,
        port: u16,
        protocol: NetworkProtocol,
    ) -> bool {
        let approver = self.approver.read().ok().and_then(|slot| slot.clone());
        let Some(approver) = approver else {
            return false;
        };
        let request = NetworkApproval {
            tool_call_id: owner.map(|call| call.tool_call_id.clone()),
            command: owner.map(|call| call.command.clone()),
            host: host.to_string(),
            port,
            protocol,
        };
        // Open until a no has stopped the command, so its time can't run out
        // between the two.
        let _asking = owner.map(|call| Asking::of(call));
        let question = approver.approve_network(request);
        // A command that ends (finished, or its turn stopped) takes its
        // question with it; an answer already given is kept, so "for the
        // session" is remembered even if the command ended with it.
        let decision = match owner {
            Some(call) => crate::inference_helpers::finish_unless_cancelled(question, &call.ended)
                .await
                .flatten(),
            None => question.await,
        };
        match decision {
            Some(ApprovalDecision::ApproveForSession | ApprovalDecision::ApproveForRepository) => {
                if let Ok(mut hosts) = self.session_hosts.lock() {
                    hosts.insert(key.to_string());
                }
                true
            }
            Some(ApprovalDecision::Approve) => true,
            // Refused by policy (nobody to ask): the connection fails and
            // the command goes on, as Codex blocks it with no approval flow.
            Some(ApprovalDecision::RejectAuto { .. }) => false,
            Some(no) => {
                // The user said no: the command that reached for the host
                // stops, as Codex cancels its execution.
                if let Some(call) = owner {
                    let feedback = match no {
                        ApprovalDecision::RejectWithFeedback { feedback } => Some(feedback),
                        _ => None,
                    };
                    if let Ok(mut refused) = call.refused.lock() {
                        // The first no stops it: a later one adds nothing.
                        refused.get_or_insert(Refusal {
                            target: format!("{host}:{port}"),
                            feedback: feedback.filter(|text| !text.trim().is_empty()),
                        });
                    }
                    call.stop.cancel();
                }
                false
            }
            None => false,
        }
    }
}

#[async_trait::async_trait]
impl HostAsker for NetworkApprovals {
    async fn allow(&self, host: &str, port: u16, protocol: NetworkProtocol) -> bool {
        if let Some(allowed) = remembered_host(host) {
            return allowed;
        }
        let key = host_key(host, port, protocol);
        if self.allowed_for_session(&key) {
            return true;
        }
        let Ok(owner) = self.owner() else {
            tracing::debug!("network: {key} refused: more than one command running");
            return false;
        };
        let pending_key = format!(
            "{}\0{key}",
            owner.as_ref().map_or("", |call| call.tool_call_id.as_str())
        );
        // Join a question already open for this command and host.
        let (answer, asking) = {
            let Ok(mut pending) = self.pending.lock() else {
                return false;
            };
            match pending.get(&pending_key) {
                Some(waiting) => (Some(waiting.clone()), None),
                None => {
                    let (tx, rx) = watch::channel(None);
                    pending.insert(pending_key.clone(), rx);
                    (None, Some(tx))
                }
            }
        };
        if let Some(mut waiting) = answer {
            return match waiting.wait_for(Option::is_some).await {
                Ok(answer) => answer.unwrap_or(false),
                Err(_) => false,
            };
        }
        // Allowed for the session while this connection came in.
        let allowed = self.allowed_for_session(&key)
            || self.ask(owner.as_ref(), &key, host, port, protocol).await;
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&pending_key);
        }
        if let Some(tx) = asking {
            let _ = tx.send(Some(allowed));
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval_flow::AgentApproval;

    /// Answers every network question with `answer` after `delay`,
    /// recording them.
    struct Answers {
        answer: ApprovalDecision,
        delay: std::time::Duration,
        asked: Mutex<Vec<NetworkApproval>>,
    }

    #[async_trait::async_trait]
    impl Approver for Answers {
        async fn approve(&self, _: AgentApproval) -> Option<ApprovalDecision> {
            None
        }
        async fn approve_network(&self, request: NetworkApproval) -> Option<ApprovalDecision> {
            self.asked.lock().unwrap().push(request);
            tokio::time::sleep(self.delay).await;
            Some(self.answer.clone())
        }
    }

    fn approvals(answer: ApprovalDecision) -> (Arc<NetworkApprovals>, Arc<Answers>) {
        let approvals = Arc::new(NetworkApprovals::default());
        let answers = Arc::new(Answers {
            answer,
            delay: std::time::Duration::ZERO,
            asked: Mutex::new(Vec::new()),
        });
        approvals.set_approver(answers.clone());
        (approvals, answers)
    }

    const HTTPS: NetworkProtocol = NetworkProtocol::Https;

    /// A host allowed or refused for good is answered without asking, on any
    /// port, in every session of the process (`remember_hosts`), as Codex's
    /// network rules apply to its running proxy.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_decided_for_good_is_answered_without_asking() {
        remember_hosts([
            ("Always.Example".to_string(), true),
            ("never.example".to_string(), false),
        ]);
        let (other, _) = approvals(ApprovalDecision::Reject);
        let (session, answers) = approvals(ApprovalDecision::Reject);
        assert!(session.allow("always.example", 443, HTTPS).await);
        assert!(
            session
                .allow("always.example", 22, NetworkProtocol::Socks5Tcp)
                .await
        );
        assert!(other.allow("always.example", 443, HTTPS).await);
        assert!(!session.allow("never.example", 443, HTTPS).await);
        assert!(answers.asked.lock().unwrap().is_empty(), "nobody is asked");
        remember_hosts([]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_yes_lets_one_connection_through_and_the_next_asks_again() {
        let (approvals, answers) = approvals(ApprovalDecision::Approve);
        let _call = approvals.register("call_1", "curl https://example.com");
        assert!(approvals.allow("example.com", 443, HTTPS).await);
        assert!(approvals.allow("example.com", 443, HTTPS).await);
        let asked = answers.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "each connection asks");
        assert_eq!(asked[0].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(
            asked[0].command.as_deref(),
            Some("curl https://example.com")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connections_waiting_on_a_question_share_its_answer() {
        let approvals = Arc::new(NetworkApprovals::default());
        let answers = Arc::new(Answers {
            answer: ApprovalDecision::Approve,
            delay: std::time::Duration::from_millis(100),
            asked: Mutex::new(Vec::new()),
        });
        approvals.set_approver(answers.clone());
        let _call = approvals.register("call_1", "npm install");
        let (a, b) = tokio::join!(
            approvals.allow("registry.example", 443, HTTPS),
            approvals.allow("registry.example", 443, HTTPS),
        );
        assert!(a && b);
        assert_eq!(answers.asked.lock().unwrap().len(), 1, "one question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_yes_for_the_session_covers_that_host_protocol_and_port() {
        let (approvals, answers) = approvals(ApprovalDecision::ApproveForSession);
        {
            let _call = approvals.register("call_1", "curl https://example.com");
            assert!(approvals.allow("example.com", 443, HTTPS).await);
        }
        let _later = approvals.register("call_2", "git fetch");
        assert!(approvals.allow("example.com", 443, HTTPS).await);
        assert_eq!(answers.asked.lock().unwrap().len(), 1);
        assert!(
            approvals
                .allow("example.com", 443, NetworkProtocol::Socks5Tcp)
                .await,
            "another protocol asks again (and this approver says yes)"
        );
        assert!(approvals.allow("example.com", 8443, HTTPS).await);
        assert_eq!(answers.asked.lock().unwrap().len(), 3, "and another port");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_no_refuses_and_stops_the_command() {
        let (approvals, _) = approvals(ApprovalDecision::Reject);
        let call = approvals.register("call_1", "curl https://example.com");
        let stopped = call.watch(async {
            assert!(!approvals.allow("example.com", 443, HTTPS).await);
            // The command goes on after the refusal; it is stopped.
            std::future::pending::<()>().await;
        });
        let told = tokio::time::timeout(std::time::Duration::from_secs(30), stopped)
            .await
            .expect("the command is stopped")
            .unwrap_err();
        assert!(
            told.contains("denied network access to example.com:443"),
            "{told}"
        );
    }

    /// The reason typed with the no reaches the model, as it does for a call
    /// refused at its approval. An empty one is a plain no.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_reason_for_a_no_is_told() {
        let plain = "Don't retry it; do without that host, or ask the user.";
        for (feedback, told) in [
            ("use the mirror", "Their feedback: use the mirror"),
            (" ", plain),
        ] {
            let (approvals, _) = approvals(ApprovalDecision::RejectWithFeedback {
                feedback: feedback.into(),
            });
            let call = approvals.register("call_1", "curl https://example.com");
            let result = call.watch(approvals.allow("example.com", 443, HTTPS)).await;
            let expected = format!(
                "The user denied network access to example.com:443, so the command was \
                 stopped. {told}"
            );
            assert_eq!(result, Err(expected), "feedback {feedback:?}");
        }
    }

    /// A command that ends as soon as its connection is refused, as
    /// `curl …; echo done` does, still reports the refusal: the refusal
    /// and the command's end are both there when the result is decided,
    /// and the refusal decides it. Racing them, the command's own result
    /// won about half the time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refusal_wins_over_a_command_that_ends_with_it() {
        let (approvals, _) = approvals(ApprovalDecision::Reject);
        for run in 0..200 {
            let call = approvals.register("call_1", "curl https://example.com; echo done");
            let result = call
                .watch(async {
                    approvals.allow("example.com", 443, HTTPS).await;
                    "done"
                })
                .await;
            let told = result.unwrap_err();
            assert!(told.contains("example.com:443"), "run {run}: {told}");
        }
    }

    /// Without a refusal the command's own result stands.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_a_refusal_the_result_stands() {
        let (approvals, _) = approvals(ApprovalDecision::Approve);
        let call = approvals.register("call_1", "curl https://example.com");
        let result = call
            .watch(async { approvals.allow("example.com", 443, HTTPS).await })
            .await;
        assert_eq!(result, Ok(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_no_command_running_the_question_names_none() {
        let (approvals, answers) = approvals(ApprovalDecision::Approve);
        assert!(approvals.allow("example.com", 443, HTTPS).await);
        let asked = answers.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].tool_call_id.is_none() && asked[0].command.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_two_commands_running_nothing_is_asked() {
        let (approvals, answers) = approvals(ApprovalDecision::Approve);
        let _a = approvals.register("call_1", "curl a");
        let _b = approvals.register("call_2", "curl b");
        assert!(!approvals.allow("example.com", 443, HTTPS).await);
        assert!(answers.asked.lock().unwrap().is_empty());
    }

    /// Never answers, as a person who hasn't yet; says when it is asked.
    #[derive(Default)]
    struct Silent {
        asked: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl Approver for Silent {
        async fn approve(&self, _: AgentApproval) -> Option<ApprovalDecision> {
            None
        }
        async fn approve_network(&self, _: NetworkApproval) -> Option<ApprovalDecision> {
            self.asked.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_question_ends_with_its_command() {
        let approvals = Arc::new(NetworkApprovals::default());
        let silent = Arc::new(Silent::default());
        approvals.set_approver(silent.clone());
        let call = approvals.register("call_1", "curl https://example.com");
        let asking = {
            let approvals = Arc::clone(&approvals);
            tokio::spawn(async move { approvals.allow("example.com", 443, HTTPS).await })
        };
        // The command ends once it has been asked about, not after a guess
        // at how long asking takes.
        silent.asked.notified().await;
        let open = call.asking();
        assert_eq!(*open.borrow(), 1, "its time limit waits for the answer");
        drop(call);
        let allowed = tokio::time::timeout(std::time::Duration::from_secs(5), asking)
            .await
            .expect("the question ended with the command")
            .unwrap();
        assert!(!allowed);
        assert_eq!(*open.borrow(), 0);
    }

    /// A refusal by policy (a headless run) isn't a person's no: the
    /// connection fails and the command goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_policy_refusal_leaves_the_command_running() {
        let (approvals, _) = approvals(ApprovalDecision::RejectAuto {
            reason: "headless".into(),
        });
        let call = approvals.register("call_1", "curl https://example.com");
        assert!(!approvals.allow("example.com", 443, HTTPS).await);
        // A refusal stops the command before `allow` returns, so it would
        // show now; no wait that a slow runner could outlast.
        assert!(!call.call.stop.is_cancelled(), "the command was stopped");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_nobody_to_ask_a_host_is_refused() {
        let approvals = Arc::new(NetworkApprovals::default());
        let _call = approvals.register("call_1", "curl https://example.com");
        assert!(!approvals.allow("example.com", 443, HTTPS).await);
    }
}
